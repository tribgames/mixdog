import { createContext, use, useCallback, useLayoutEffect, useRef, useSyncExternalStore } from 'react';
import { textPaints } from '../../../../packages/protocol-client/src/rows.ts';
import { useConversationCovered } from './conversation-cover';
import { onSessionPreviewsDeleted } from './image-preview-store';
import { promisePlacing } from './layout-reader';
import { dropStreamFadeTimelines, reducedMotion } from './markdown-stream-fade';
import { streamClock } from './stream-clock';
import {
  createRevealHoldScan,
  pacedRevealCeiling,
  pacedRevealStep,
  pacedWordEnd,
  type RevealHoldScan,
  revealHold,
} from './stream-reveal-hold';
import { PaneHandOverContext } from './session-rail-layout';
import { SurfaceActiveContext } from './surface-activity';
import { transcriptRowNamespace } from './transcript-virtual-cache';
import { EntryOnScreenContext } from './use-session-entry-trace';

/** Unpaced: least time between two paints of a growing part. */
const REVEAL_INTERVAL_MS = 33;
/** Paced: text shows at most this long after it arrives, early in a part: what arrived longer ago shows by then
 *  (the floor), and each frame reveals at the slowest speed that keeps every arrival inside it. */
const REVEAL_LAG_MS = 300;
/** Paced: the lag grows by this share of the time the part has streamed, a reserve that rides out a stall. */
const REVEAL_LAG_SHARE = 0.1;
/** Paced: the lag spans this many average gaps between deliveries, and the ease, when that is longer (a relayed
 *  stream arrives a round trip at a time): one delivery drains until the next arrives. */
const REVEAL_GAP_SHARE = 1.5;
/** Paced: the longest lag, however long the part streamed or far apart its deliveries are. */
export const REVEAL_LAG_MAX_MS = 1200;
/** Paced: the reveal speeds up toward what it needs over about this long, aiming that much before each deadline so a
 *  burst picks up speed instead of landing; it slows down at once. */
const REVEAL_EASE_MS = 120;
/** Paced: how fast the lag may shrink while text waits, in ms a ms. */
const REVEAL_LAG_SHRINK = 0.5;
/** Paced: the share of a new gap between deliveries the gap they average takes. */
const REVEAL_GAP_WEIGHT = 0.3;
/** Paced: the slowest rate while anything waits, the stepped pacer's slowest cadence (22 characters per 150 ms), so a
 *  short backlog shows as soon as it did. */
const REVEAL_MIN_CHARS_PER_MS = 22 / 150;
/** Paced: the shortest time a deadline is taken to be away: one frame at 60 Hz. */
const REVEAL_FRAME_MS = 1000 / 60;
/** Paced: the shortest a frame is taken to last: two may come next to no time apart. */
const REVEAL_FRAME_MIN_MS = 1;
/** Paced: an ended part shows what still waits within this long, at an even rate (a 200 characters/s stream leaves
 *  about 110 waiting, some 15 frames at 60 Hz). */
export const REVEAL_END_MS = 250;
/** Paced: a part with no row in view reveals this often, not every frame. */
const REVEAL_OFFSCREEN_MS = 100;
const REGISTRY_LIMIT = 64;

/** The conversation is entering, its rows laid out unseen: what a live part received before it was shown is no
 *  arrival, and shows whole. A restore brings an already visible row up to date in one commit. */
export const TranscriptEnteringContext = createContext<boolean | 'restore'>(false);
/** Whether still-streaming `text` paints anything: a row opens only with
 *  text that shows (not only whitespace or markdown markers). */
export const streamingTextPaints = textPaints;

/** Paced: how long after it arrives text may show, in a part that has streamed for `streamedMs` with deliveries
 *  `gapMs` apart on average (0: one so far). */
function revealLag(streamedMs: number, gapMs: number): number {
  return Math.min(
    REVEAL_LAG_MAX_MS,
    Math.max(REVEAL_LAG_MS + REVEAL_LAG_SHARE * streamedMs, REVEAL_GAP_SHARE * gapMs + REVEAL_EASE_MS)
  );
}

/** A part's reveal, while it streams or drains and a row shows it. An ended part's is let go once it shows all its text,
 *  any part's once no row shows it: its mark stays. */
interface RevealEntry {
  key: string;
  /** Received text. */
  text: string;
  /** Its source's word for it (the live text's `textEpoch`): while it stays, each text received only grew the one
   *  before, and nothing compares them. */
  source: unknown;
  /** How far the received text's fences were read (stream-reveal-hold), for its source. */
  scan: RevealHoldScan;
  /** The part ended. */
  ended: boolean;
  /** End of what shows. */
  shown: number;
  /** What may show: the hold-back of the received text. */
  ceiling: number;
  paced: boolean;
  /** Unpaced: no paint before this. */
  nextAt: number;
  /** Unpaced: the paint waiting for nextAt. */
  timer: ReturnType<typeof setTimeout> | null;
  /** Paced: the animation frame that reveals next. */
  frame: ReturnType<typeof requestAnimationFrame> | null;
  /** Paced: the wait until a frame has something to show again (quietFor). */
  rest: ReturnType<typeof setTimeout> | null;
  /** Paced: its rows in view. */
  viewers: Set<object>;
  /** Paced, none of its rows in view, or covered: the tick that reveals next, whether it is, and whether by a cover. */
  slow: ReturnType<typeof setTimeout> | null;
  offscreen: boolean;
  covered: boolean;
  /** Paced: when the last frame revealed (or the reveal restarted). */
  frameAt: number;
  /** Paced: the fraction of a character the frames so far left over. */
  carry: number;
  /** Paced: characters a ms revealed lately. */
  speed: number;
  /** Paced: when the reveal began, the start of the time the lag's share grows with. */
  startedAt: number;
  /** Paced: the deliveries not yet past the lag, oldest first: when each arrived and the end of what may show it made. */
  arrivals: { at: number; end: number }[];
  /** Paced: the end of what the last delivery made show (what arrivals tell of). */
  arrived: number;
  /** Paced: when the last delivery arrived (null: none), and the gap between deliveries on average (0: one so far). */
  arrivedAt: number | null;
  gap: number;
  /** Paced: what arrived longer than the lag ago, which shows. */
  floor: number;
  /** Paced: the lag the last frame kept (0: none yet, or nothing waited since). */
  lag: number;
  /** Paced: nothing waited; the next arrival times the reveal from itself. */
  idle: boolean;
  /** Paced: the part ended with text still waiting, which shows by `endsAt`. */
  draining: boolean;
  endsAt: number;
  /** Set on every paint, unique across entries: the store version rows
   *  subscribe to. */
  version: number;
  /** The last rewrite of its received text (0: none), unique across
   *  entries; the word fade starts over on a new one. */
  revision: number;
  /** How many times the text that showed was rewritten rather than grown. */
  rewrites: number;
}

/** What a reveal let go leaves of itself, no text: how far it showed, of what source, and its revision and rewrites.
 *  A row of the part streaming or mounting again goes on from there; nothing it showed shows again as new. */
interface RevealMark {
  shown: number;
  source: unknown;
  revision: number;
  rewrites: number;
}

const registry = new Map<string, RevealEntry>();
/** The marks of the reveals let go, the newest REGISTRY_LIMIT. */
const marks = new Map<string, RevealMark>();
/** Mounted rows by key; they outlive the key's entry. */
const subscribers = new Map<string, Set<() => void>>();
let versions = 0;
/** Paced: how long the screen's last frame took. */
let frameMs = REVEAL_FRAME_MS;
let revisions = 0;

function subscribed(key: string): boolean {
  return (subscribers.get(key)?.size ?? 0) > 0;
}

/** Keeps the registry near REGISTRY_LIMIT by dropping the oldest entries no
 *  row subscribes to. */
function remember(key: string, entry: RevealEntry): void {
  registry.delete(key);
  registry.set(key, entry);
  for (const [oldKey, old] of registry) {
    if (registry.size <= REGISTRY_LIMIT) break;
    if (old === entry || subscribed(oldKey)) continue;
    forget(oldKey, old);
  }
}

/** `entry` is let go; its mark stays. */
function forget(key: string, entry: RevealEntry): void {
  pause(entry);
  registry.delete(key);
  marks.delete(key);
  marks.set(key, { shown: entry.shown, source: entry.source, revision: entry.revision, rewrites: entry.rewrites });
  for (const oldKey of marks.keys()) {
    if (marks.size <= REGISTRY_LIMIT) break;
    marks.delete(oldKey);
  }
}

function documentHidden(): boolean {
  return typeof document !== 'undefined' && document.hidden;
}

function notify(entry: RevealEntry): void {
  versions += 1;
  entry.version = versions;
  for (const listener of [...(subscribers.get(entry.key) ?? [])]) listener();
}

function wake(entry: RevealEntry, ms: number): void {
  if (entry.timer !== null) clearTimeout(entry.timer);
  entry.timer = setTimeout(() => tick(entry), Math.max(0, Math.ceil(ms)));
}

function pause(entry: RevealEntry): void {
  if (entry.timer !== null) clearTimeout(entry.timer);
  entry.timer = null;
  if (entry.frame !== null) cancelAnimationFrame(entry.frame);
  entry.frame = null;
  stopRest(entry);
  if (entry.slow !== null) clearTimeout(entry.slow);
  entry.slow = null;
}

function stopRest(entry: RevealEntry): void {
  if (entry.rest !== null) clearTimeout(entry.rest);
  entry.rest = null;
}

/** Paced: whether a frame of `entry` still pays back what the ones before showed past their share, nothing due. */
function paysBack(entry: RevealEntry): boolean {
  return entry.carry < 0 && entry.floor <= entry.shown;
}

/** Paced: such a frame of `entry` at `at`. */
function payBack(entry: RevealEntry, at: number): void {
  const elapsed = at - entry.frameAt;
  entry.frameAt = at;
  entry.carry += pacedSpeed(entry, at, elapsed) * elapsed;
}

/** Paced: how long from `now` the frames coming show no more of `entry` unless text arrives, short of that by a frame and
 *  by what a timer may be late (15.6 ms, a tick of Windows' on battery): they are worked out ahead as they would run. A
 *  frame asked for meanwhile has the whole window styled, laid out and drawn for nothing. */
function quietFor(entry: RevealEntry, now: number): number {
  if (entry.draining || !paysBack(entry)) return 0;
  const ahead = { ...entry, arrivals: [...entry.arrivals] };
  let until = ahead.frameAt;
  for (;;) {
    payBack(ahead, ahead.frameAt + frameMs);
    if (ahead.carry >= 1 || ahead.floor > ahead.shown) break;
    until = ahead.frameAt;
    if (ahead.carry >= 0) break;
  }
  return until - frameMs - REVEAL_FRAME_MS - now;
}

/** Paced: `entry` rests no more: the frames up to `now` that asked for none are made up. */
function endRest(entry: RevealEntry, now: number): void {
  if (entry.rest === null) return;
  stopRest(entry);
  while (paysBack(entry) && now - entry.frameAt >= frameMs) payBack(entry, entry.frameAt + frameMs);
}

/** Paced: `entry` reveals on the coming animation frames (stream-clock), past those with nothing to show (quietFor), or,
 *  none of its rows in view, every REVEAL_OFFSCREEN_MS. A hidden document has none: what may show shows at once.
 *  `asked`: called in the animation frame of this time. */
function animate(entry: RevealEntry, unseen = entry.offscreen, asked?: number): void {
  if (documentHidden()) {
    showUnpaced(entry);
    notify(entry);
    return;
  }
  if (entry.frame !== null || entry.rest !== null || entry.slow !== null) return;
  const next = (at?: number) => {
    entry.frame = null;
    entry.slow = null;
    const now = performance.now();
    const inFrame = at !== undefined;
    const goesOn = unseen ? revealUnseen(entry, now, inFrame) : reveal(entry, now, inFrame);
    if (goesOn) animate(entry, entry.offscreen, at);
  };
  const frame = (from?: number) => {
    entry.frame = requestAnimationFrame((at) => {
      if (from !== undefined) frameMs = Math.max(REVEAL_FRAME_MIN_MS, Math.min(at - from, REVEAL_FRAME_MS));
      if (streamClock.due(at)) next(at);
      else frame(at);
    });
  };
  if (entry.offscreen) {
    entry.slow = setTimeout(next, REVEAL_OFFSCREEN_MS);
    return;
  }
  const quietMs = quietFor(entry, performance.now());
  if (quietMs < frameMs) frame(asked);
  else {
    entry.rest = setTimeout(() => {
      endRest(entry, performance.now());
      frame();
    }, Math.floor(quietMs));
  }
}

/** Paced: whether `row` of `entry` is `inView` (not in a pane out of view, nor on a surface kept behind another), or
 *  `covered` by a phone sheet. The reveal runs for the rows in view, whichever others show the part. Back in view it
 *  reveals on the next frame; uncovered at once, so the frame that shows it again is not a tick behind. */
function placeReveal(entry: RevealEntry, row: object, inView: boolean, covered: boolean): void {
  if (inView) entry.viewers.add(row);
  else entry.viewers.delete(row);
  const uncovered = entry.covered && !covered;
  entry.covered = covered;
  const offscreen = entry.viewers.size === 0 || covered;
  if (entry.offscreen === offscreen) return;
  entry.offscreen = offscreen;
  if (entry.rest !== null) {
    endRest(entry, performance.now());
    animate(entry);
  }
  if (offscreen || entry.slow === null) return;
  clearTimeout(entry.slow);
  entry.slow = null;
  if (!uncovered || revealUnseen(entry, performance.now())) animate(entry, true);
}

/** A row of `key` mounts: its reveal runs while any is mounted. */
function subscribe(key: string, listener: () => void): () => void {
  let rows = subscribers.get(key);
  if (!rows) {
    rows = new Set();
    subscribers.set(key, rows);
  }
  rows.add(listener);
  const entry = registry.get(key);
  if (rows.size === 1 && entry && entry.ceiling > entry.shown) resume(entry);
  return () => {
    rows.delete(listener);
    if (rows.size > 0) return;
    if (subscribers.get(key) === rows) subscribers.delete(key);
    const current = registry.get(key);
    // No row shows it: it is let go, its mark keeping how far it showed.
    if (current) forget(key, current);
  };
}

// A deleted session's rows never reveal again.
onSessionPreviewsDeleted((sessionId) => {
  const prefixes = [...new Set([`${sessionId}:`, `${transcriptRowNamespace(sessionId)}:`])];
  const gone = (key: string) => prefixes.some((prefix) => key.startsWith(prefix));
  for (const [key, entry] of registry) if (gone(key)) forget(key, entry);
  for (const key of marks.keys()) if (gone(key)) marks.delete(key);
  dropStreamFadeTimelines(prefixes);
});

/** Unpaced: show everything that may show. */
function paint(entry: RevealEntry, now: number): void {
  entry.shown = entry.ceiling;
  entry.nextAt = now + REVEAL_INTERVAL_MS;
}

/** Everything that may show shows at once, not paced in (the document is or
 *  was hidden meanwhile): a new revision, so it shows unfaded
 *  (markdown-stream-fade). */
function showUnpaced(entry: RevealEntry): void {
  entry.shown = entry.ceiling;
  entry.draining = false;
  entry.idle = true;
  pause(entry);
  revisions += 1;
  entry.revision = revisions;
}

/** A row of `entry` mounted again: its reveal goes on from where it stopped,
 *  timed from now. */
function resume(entry: RevealEntry): void {
  if (!entry.paced) {
    if (entry.timer === null) wake(entry, 0);
    return;
  }
  entry.frameAt = performance.now();
  entry.carry = 0;
  animate(entry);
}

/** Unpaced: the paint that waited for `nextAt`. */
function tick(entry: RevealEntry): void {
  entry.timer = null;
  // No row mounted: the next mount resumes it.
  if (!subscribed(entry.key) || entry.paced) return;
  if (documentHidden() || entry.ceiling <= entry.shown) return;
  paint(entry, performance.now());
  notify(entry);
}

/** Paced: the characters a ms `entry` reveals in the frame at `now`, `elapsed` after the last: what arrived a lag ago
 *  is due (the floor), and the speed eases toward the slowest that shows each later delivery a REVEAL_EASE_MS before
 *  its own deadline. While text waits the lag shrinks no faster than REVEAL_LAG_SHRINK, so deliveries speeding up
 *  after a slow stretch bring no backlog due at once. */
function pacedSpeed(entry: RevealEntry, now: number, elapsed: number): number {
  const lag = Math.max(revealLag(now - entry.startedAt, entry.gap), entry.lag - elapsed * REVEAL_LAG_SHRINK);
  entry.lag = lag;
  const arrivals = entry.arrivals;
  let due = 0;
  while (due < arrivals.length && (arrivals[due]?.at ?? now) <= now - lag) due += 1;
  if (due > 0) entry.floor = Math.max(entry.floor, arrivals[due - 1]?.end ?? 0);
  arrivals.splice(0, due);
  let need = REVEAL_MIN_CHARS_PER_MS;
  for (const { at, end } of arrivals) {
    need = Math.max(need, (end - entry.shown) / Math.max(REVEAL_FRAME_MS, at + lag - REVEAL_EASE_MS - now));
  }
  // Speeding up and slowing down both ease over REVEAL_EASE_MS; what waits never drains sooner than that, so the reveal
  // slows with a backlog it nearly caught up on instead of running into the newest text and stalling there.
  const eased = entry.speed + (need - entry.speed) * Math.min(1, elapsed / REVEAL_EASE_MS);
  entry.speed = Math.min(eased, Math.max(need, (entry.ceiling - entry.shown) / REVEAL_EASE_MS));
  return entry.speed;
}

/** Paced: one animation frame of `entry`'s reveal at `now`: at least a character while any waits, more as deliveries
 *  come faster (pacedSpeed); ended, what waits shows evenly by its deadline. Whether it reveals on in the next frame.
 *  `inFrame`: called in that frame, which draws what it shows. */
function reveal(entry: RevealEntry, now: number, inFrame = false): boolean {
  // No row mounted: the next mount resumes it.
  if (!entry.paced || !subscribed(entry.key)) return false;
  const text = entry.text;
  const backlog = entry.ceiling - entry.shown;
  const first = text.search(/\S/);
  if (backlog <= 0 || first === -1 || first >= entry.ceiling) {
    // Nothing that paints waits.
    entry.idle = true;
    if (entry.draining) {
      entry.shown = entry.ceiling;
      entry.draining = false;
      if (inFrame) promisePlacing();
      notify(entry);
    }
    return false;
  }
  const elapsed = Math.max(0, now - entry.frameAt);
  const endsIn = entry.draining ? entry.endsAt - entry.frameAt : Number.POSITIVE_INFINITY;
  entry.frameAt = now;
  // Ended: a next frame as far off as this one was would come past the deadline, so this one shows what still waits.
  const last = 2 * elapsed >= endsIn;
  const rate = entry.draining
    ? Math.max(REVEAL_MIN_CHARS_PER_MS, backlog / Math.max(1, endsIn))
    : pacedSpeed(entry, now, elapsed);
  const allowance = last ? backlog : entry.carry + rate * elapsed;
  const floor = entry.draining ? 0 : entry.floor - entry.shown;
  // A frame still paying back a line that showed whole (below) reveals nothing, unless something is due.
  if (allowance < 1 && floor <= 0 && entry.carry < 0) {
    entry.carry = allowance;
    return true;
  }
  const chars = Math.max(1, Math.floor(allowance), floor);
  const from = Math.max(entry.shown, first);
  let end = pacedRevealStep(text, from, entry.ceiling, chars, entry.scan);
  // A step ends on a word boundary: on to the end of the word, or, a word still arriving at the ceiling, back to its
  // start (unless something is due).
  const word = pacedWordEnd(text, from, end, entry.ceiling, !entry.ended && !last && floor <= 0);
  if (word > end) end = pacedRevealStep(text, from, entry.ceiling, word - from, entry.scan);
  else if (word < end) end = word;
  entry.shown = end;
  // A step past the frame's share (a held line, a table row or fence, showing whole; a word's end) is paid back by the
  // frames after; one short of it (a word held back) leaves its share to them.
  const advanced = end - from;
  entry.carry =
    advanced >= chars ? Math.max(0, allowance - chars) - (advanced - chars) : Math.max(0, allowance - advanced);
  if (entry.shown >= entry.ceiling) {
    entry.idle = true;
    entry.draining = false;
    entry.carry = 0;
  }
  if (inFrame) promisePlacing();
  notify(entry);
  return !entry.idle;
}

/** Paced: `entry`, which nobody saw since its last reveal, shows what the frames up to `now` would have shown: seen
 *  again it goes on from there, no tick's worth of text at once. */
function revealUnseen(entry: RevealEntry, now: number, inFrame = false): boolean {
  while (now - entry.frameAt >= 2 * REVEAL_FRAME_MS) {
    if (!reveal(entry, entry.frameAt + REVEAL_FRAME_MS, inFrame)) return false;
  }
  return reveal(entry, now, inFrame);
}

if (typeof document !== 'undefined') {
  // Hidden, the document runs no animation frames; shown again, what arrived
  // meanwhile shows at once.
  document.addEventListener('visibilitychange', () => {
    const now = performance.now();
    for (const entry of registry.values()) {
      if (entry.ceiling <= entry.shown && !entry.draining) continue;
      showUnpaced(entry);
      entry.nextAt = now + REVEAL_INTERVAL_MS;
      notify(entry);
    }
  });
}

/** Paced: what a part's first text shows: all of it when nobody can see it paced in, else a frame's first character. */
function firstShown(text: string, ceiling: number, scan: RevealHoldScan): number {
  const first = text.search(/\S/);
  if (first === -1 || first >= ceiling) return 0;
  return documentHidden() ? ceiling : pacedRevealStep(text, first, ceiling, 1, scan);
}

function commonPrefix(left: string, right: string, limit: number): number {
  let at = 0;
  while (at < limit && left.charCodeAt(at) === right.charCodeAt(at)) at += 1;
  return at;
}

/** What one render of a row shows. */
interface RevealView {
  /** End of what shows. */
  shown: number;
  /** What may show. */
  ceiling: number;
  /** The last revision of what shows. */
  revision: number;
  /** How many times the text that showed was rewritten rather than grown. */
  rewrites: number;
  /** The part ended with text still waiting, which goes on revealing. */
  draining: boolean;
  /** The text's source word and how far its fences were read. */
  source: unknown;
  scan: RevealHoldScan;
}

/** What a render of row `key`, whose committed reveal is `entry`, shows of `text` from `source` at `now` (`live`: the
 *  part still streams; ended, what still waits goes on revealing on animation frames, all of it within REVEAL_END_MS;
 *  `entering`: shown whole as received, the next reveal going on from there). Without an entry it goes on from the mark
 *  a reveal let go left. Worked out from the committed reveal; nothing is recorded. */
function revealView(
  key: string,
  entry: RevealEntry | undefined,
  text: string,
  now: number,
  paced: boolean,
  live: boolean,
  entering: boolean | 'restore',
  source: unknown
): RevealView {
  const from = entry ?? marks.get(key);
  // Whether the text that showed was rewritten rather than grown. While a live text's source keeps its word for it, it
  // only grew. Otherwise (a new word, as a fresh fold of the same reply gives, or none on either side) it grew only when
  // it goes on from what showed, an ended part's text too; with no text kept to tell, it was rewritten.
  let rewritten = false;
  const grows = live && source !== undefined && source === from?.source;
  if (!grows && entry && text !== entry.text) rewritten = !text.startsWith(entry.text.slice(0, entry.shown));
  else if (!grows && from && live && !entry) rewritten = true;
  const revision = rewritten ? revisions + 1 : (from?.revision ?? 0);
  const rewrites = (from?.rewrites ?? 0) + (rewritten ? 1 : 0);
  // Fences read so far hold only for text known to go on from them: the same word's, or the very same text.
  const reads = grows || (entry?.source === source && text === entry?.text);
  const scan = entry && !rewritten && reads ? entry.scan : createRevealHoldScan();
  const view = { revision, rewrites, draining: false, source, scan };
  const held = !live ? text.length : paced ? pacedRevealCeiling(text, scan) : revealHold(text, text.length, true, scan);
  if (entering === 'restore') {
    const shown = rewritten ? held : Math.max(held, from?.shown ?? 0);
    return { ...view, shown, ceiling: shown, revision: revisions + 1 };
  }
  if (!live) {
    // A row mounting again (none subscribed) shows whole what ended while no row showed it: nobody saw it arrive. However
    // much the end delivered, a shown row reveals it within REVEAL_END_MS.
    const drains =
      paced &&
      !rewritten &&
      !documentHidden() &&
      entry !== undefined &&
      subscribed(entry.key) &&
      entry.shown > 0 &&
      entry.shown < text.length;
    if (drains) return { ...view, shown: entry.shown, ceiling: text.length, draining: true };
    return { ...view, shown: text.length, ceiling: text.length };
  }
  if (!from) {
    const shown = paced ? firstShown(text, held, scan) : held;
    // Nobody sees it paced in: it shows at once, unfaded.
    const unseen = paced && shown > 0 && documentHidden();
    return { ...view, shown, ceiling: held, ...(unseen ? { revision: revisions + 1 } : {}) };
  }
  if (entry && text === entry.text && paced === entry.paced && !rewritten) {
    return { ...view, shown: entry.shown, ceiling: entry.ceiling };
  }
  // A rewrite keeps what still reads the same of what showed; with no text kept to tell, as much as showed.
  let shown =
    rewritten && entry
      ? commonPrefix(entry.text, text, Math.min(entry.shown, text.length))
      : Math.min(from.shown, text.length);
  const ceiling = Math.max(held, shown);
  if (!paced) {
    const paints = entering || rewritten || shown === 0 || !entry || paced !== entry.paced || now >= entry.nextAt;
    return { ...view, shown: paints ? ceiling : shown, ceiling };
  }
  // Nobody sees it paced in: it shows at once, unfaded.
  if (documentHidden() && ceiling > shown) return { ...view, shown: ceiling, ceiling, revision: revisions + 1 };
  if (shown === 0) shown = firstShown(text, ceiling, scan);
  return { ...view, shown, ceiling };
}

/** Paced: what may show of `entry` reached its ceiling at `now`: past what arrived before, a delivery the lag times. */
function arrive(entry: RevealEntry, now: number): void {
  const end = entry.ceiling;
  if (end <= entry.arrived) return;
  if (entry.arrivedAt !== null) {
    const gap = Math.min(now - entry.arrivedAt, REVEAL_LAG_MAX_MS);
    entry.gap = entry.gap === 0 ? gap : entry.gap + (gap - entry.gap) * REVEAL_GAP_WEIGHT;
  }
  entry.arrivedAt = now;
  entry.arrived = end;
  // What already shows is due no more.
  const shown = entry.shown;
  const pending = entry.arrivals.findIndex((arrival) => arrival.end > shown);
  entry.arrivals.splice(0, pending === -1 ? entry.arrivals.length : pending);
  // Nothing waited: the lag starts over from what the deliveries give now.
  if (entry.arrivals.length === 0) entry.lag = 0;
  if (end > shown) entry.arrivals.push({ at: now, end });
}

/** A render of row `key` showing `view` of `text` committed at `now`: the
 *  reveal goes on from there (a mode change keeps what shows), or, the part
 *  ended (`live` false), it reveals what still waits before resting. */
function recordReveal(key: string, text: string, view: RevealView, paced: boolean, live: boolean, now: number): void {
  let entry = registry.get(key);
  if (
    entry?.text === text &&
    entry.source === view.source &&
    entry.shown === view.shown &&
    entry.ceiling === view.ceiling &&
    entry.revision === view.revision &&
    entry.rewrites === view.rewrites &&
    entry.paced === paced &&
    entry.draining === view.draining &&
    entry.ended === !live
  ) {
    return;
  }
  if (!entry) {
    entry = {
      key,
      text,
      source: view.source,
      scan: view.scan,
      ended: false,
      shown: 0,
      ceiling: 0,
      paced,
      nextAt: now,
      timer: null,
      frame: null,
      rest: null,
      viewers: new Set(),
      slow: null,
      offscreen: false,
      covered: false,
      frameAt: now,
      carry: 0,
      speed: REVEAL_MIN_CHARS_PER_MS,
      startedAt: now,
      arrivals: [],
      arrived: 0,
      arrivedAt: null,
      gap: 0,
      floor: 0,
      lag: 0,
      idle: false,
      draining: false,
      endsAt: 0,
      version: 0,
      revision: 0,
      rewrites: 0,
    };
    marks.delete(key);
    remember(key, entry);
  }
  endRest(entry, now);
  // What may show no longer goes on from what the deliveries timed: they time it over from here.
  if (entry.paced !== paced || entry.rewrites !== view.rewrites || view.ceiling < entry.arrived) {
    entry.arrivals = [];
    entry.arrived = 0;
    entry.floor = 0;
  }
  if (entry.paced !== paced) {
    entry.paced = paced;
    entry.nextAt = now;
    entry.frameAt = now;
    entry.carry = 0;
    entry.idle = false;
  }
  if (!paced && view.shown !== entry.shown) entry.nextAt = now + REVEAL_INTERVAL_MS;
  // Nothing waited: the reveal times itself from this arrival.
  if (text !== entry.text && entry.idle) {
    entry.idle = false;
    entry.frameAt = now;
    entry.carry = 0;
  }
  if (view.draining && !entry.draining) entry.endsAt = now + REVEAL_END_MS;
  entry.text = text;
  entry.source = view.source;
  entry.scan = view.scan;
  entry.ended = !live;
  entry.shown = view.shown;
  entry.ceiling = view.ceiling;
  entry.revision = view.revision;
  entry.rewrites = view.rewrites;
  entry.draining = view.draining;
  revisions = Math.max(revisions, view.revision);
  if (paced && live) arrive(entry, now);
  if (!live && !view.draining) {
    // Ended and all shown: nothing of its reveal is needed again but its mark.
    forget(key, entry);
    return;
  }
  if (entry.ceiling <= entry.shown) {
    entry.draining = false;
    entry.idle = true;
    return;
  }
  if (!subscribed(key)) return;
  if (paced) animate(entry);
  else if (entry.timer === null) wake(entry, entry.nextAt - now);
}

/** The painted text of one transcript row. A live assistant part (`key`,
 *  `streaming`) shows what it received, paced in on animation frames when
 *  `paced`, else coalesced; anything else shows `text` whole (once a paced
 *  part's waiting text has revealed). `source`: the live text's source word for it (its `textEpoch`): while it stays
 *  the text only grows, and a new one is a rewrite. `revision` names the last change of the
 *  painted text that was not paced in (a rewrite, or what showed while the
 *  document was hidden; a later one is larger; 0: none known): text shown by
 *  it shows unfaded. `rewrites` counts the times the painted text was
 *  rewritten rather than grown: while it stays, each painted text continues the
 *  one before. `joined`: what shows was not revealed here: the reveal goes on from an earlier render's, this row's or
 *  another's (a row mounting again shows what showed before), or the conversation is entering (what arrived before the
 *  row was seen shows whole). */
export function useTranscriptTextReveal({
  key,
  text,
  streaming,
  paced = false,
  source,
}: {
  key: string;
  text: string;
  streaming: boolean;
  paced?: boolean;
  source?: unknown;
}): { text: string; revision: number; rewrites: number; draining: boolean; joined: boolean } {
  const entry = key ? registry.get(key) : undefined;
  // Read only by a row that streams or still reveals: a settled one is not rendered again as its pane enters, hands over
  // or is kept behind another.
  const revealing = Boolean(key) && (streaming || entry !== undefined);
  const entering = revealing ? use(TranscriptEnteringContext) : false;
  const inView =
    revealing && use(EntryOnScreenContext) && use(PaneHandOverContext) !== 'outgoing' && use(SurfaceActiveContext);
  const mode = paced && !reducedMotion() && entering !== true;
  const view = revealing ? revealView(key, entry, text, performance.now(), mode, streaming, entering, source) : null;
  const active = Boolean(key) && (streaming || Boolean(view?.draining));
  const covered = useConversationCovered(active);
  const subscribeRow = useCallback(
    (listener: () => void) => (active ? subscribe(key, listener) : () => {}),
    [key, active]
  );
  // Read even once the row stops following: the render the drain's last paint brings is its first not to follow, and a
  // fixed 0 there would match the version of an entry that had not painted yet, so React would drop that render.
  const version = useCallback(() => (key ? (registry.get(key)?.version ?? 0) : 0), [key]);
  useSyncExternalStore(subscribeRow, version, version);
  const committed = key ? registry.get(key) : undefined;
  const latest =
    committed !== entry && key && (streaming || committed)
      ? revealView(key, committed, text, performance.now(), mode, streaming, entering, source)
      : view;
  const row = useRef(null);
  useLayoutEffect(() => {
    if (latest) recordReveal(key, text, latest, mode, streaming, performance.now());
    const recorded = key ? registry.get(key) : undefined;
    if (recorded) placeReveal(recorded, row, inView, covered);
  });
  useLayoutEffect(() => () => void registry.get(key)?.viewers.delete(row), [key]);
  let shown = text.length;
  if (latest) shown = Math.min(latest.shown, text.length);
  else if (streaming) shown = revealHold(text, text.length, true);
  const full = shown >= text.length;
  return {
    text: full ? text : text.slice(0, shown),
    revision: latest?.revision ?? 0,
    rewrites: latest?.rewrites ?? 0,
    draining: !full && Boolean(latest?.draining),
    joined: committed !== undefined || (Boolean(key) && marks.has(key)) || entering === true,
  };
}
