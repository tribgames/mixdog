import { createContext, useCallback, useContext, useLayoutEffect, useSyncExternalStore } from 'react';
import { onSessionPreviewsDeleted } from './image-preview-store';
import { dropStreamFadeTimelines, reducedMotion } from './markdown-stream-fade';
import {
  createRevealHoldScan,
  pacedRevealCeiling,
  pacedRevealStep,
  type RevealHoldScan,
  revealHold,
} from './stream-reveal-hold';
import { transcriptRowNamespace } from './transcript-virtual-cache';

/** Unpaced: least time between two paints of a growing part. */
export const REVEAL_INTERVAL_MS = 33;
/** Paced: what waits drains at `backlog / REVEAL_LAG_MS` characters a ms, so text arriving steadily shows about this
 *  long after it arrives, a burst raises the rate in proportion and a stall of a few hundred ms keeps text flowing (the
 *  lag the stepped pacer before this one aimed for). */
const REVEAL_LAG_MS = 550;
/** Paced: the slowest rate while anything waits, the stepped pacer's slowest cadence (22 characters per 150 ms), so a
 *  short backlog shows as soon as it did. */
const REVEAL_MIN_CHARS_PER_MS = 22 / 150;
/** Paced: an ended part shows what still waits within this long, at an even rate (a 200 characters/s stream leaves
 *  about 110 waiting, some 15 frames at 60 Hz). */
export const REVEAL_END_MS = 250;
/** Paced: a first text longer than this shows at once, unfaded (streamFadeTimeline's `primed`). */
export const REVEAL_JOIN_CHARS = 400;
/** Paced: one delivery this large over a backlog this large shows at once. */
const REVEAL_REJOIN_CHARS = 600;
const REGISTRY_LIMIT = 64;

/** The conversation is entering, its rows laid out unseen: what a live part received before it was shown is no
 *  arrival, and shows whole. A restore brings an already visible row up to date in one commit. */
export const TranscriptEnteringContext = createContext<boolean | 'restore'>(false);
/** A character that paints something (not whitespace or a markdown marker). */
const PAINTING_CHAR = /[^`*_~[\]()<>#|\\!\s]/;

/** Whether still-streaming `text` paints anything: a row opens only with
 *  text that shows (not only whitespace or markdown markers). */
export function streamingTextPaints(text: string): boolean {
  return PAINTING_CHAR.test(text);
}

/** Paced: characters a ms revealed while `backlog` characters wait; an ended part's remaining `endsIn` ms hold it to
 *  an even rate that shows the rest by then. */
export function revealRate(backlog: number, endsIn = Number.POSITIVE_INFINITY): number {
  return Math.max(backlog / REVEAL_LAG_MS, REVEAL_MIN_CHARS_PER_MS, backlog / Math.max(1, endsIn));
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
  /** Paced: when the last frame revealed (or the reveal restarted). */
  frameAt: number;
  /** Paced: the fraction of a character the frames so far left over. */
  carry: number;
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
let revisions = 0;

/** The reveals held, and the characters of received text they hold. */
export function transcriptRevealHeld(): { entries: number; characters: number } {
  let characters = 0;
  for (const entry of registry.values()) characters += entry.text.length;
  return { entries: registry.size, characters };
}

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
}

/** Paced: `entry` reveals on the coming animation frames. A hidden document
 *  has none: what may show shows at once. */
function animate(entry: RevealEntry): void {
  if (documentHidden()) {
    showUnpaced(entry);
    notify(entry);
    return;
  }
  if (entry.frame !== null) return;
  entry.frame = requestAnimationFrame(() => {
    entry.frame = null;
    if (reveal(entry, performance.now())) animate(entry);
  });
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
  if (entry.frame !== null) cancelAnimationFrame(entry.frame);
  entry.frame = null;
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

/** Paced: one animation frame of `entry`'s reveal at `now`: at least a
 *  character while any waits, more as the backlog grows (revealRate). Whether
 *  it reveals on in the next frame. */
function reveal(entry: RevealEntry, now: number): boolean {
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
      notify(entry);
    }
    return false;
  }
  const elapsed = Math.max(0, now - entry.frameAt);
  const endsIn = entry.draining ? entry.endsAt - entry.frameAt : Number.POSITIVE_INFINITY;
  entry.frameAt = now;
  // Ended: a next frame as far off as this one was would come past the deadline, so this one shows what still waits.
  const last = 2 * elapsed >= endsIn;
  const allowance = last ? backlog : entry.carry + revealRate(backlog, endsIn) * elapsed;
  const chars = Math.max(1, Math.floor(allowance));
  entry.carry = Math.max(0, allowance - chars);
  entry.shown = pacedRevealStep(text, Math.max(entry.shown, first), entry.ceiling, chars, entry.scan);
  if (entry.shown >= entry.ceiling) {
    entry.idle = true;
    entry.draining = false;
    entry.carry = 0;
  }
  notify(entry);
  return !entry.idle;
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

/** Paced: what a part's first text shows: all of it when long or nobody can
 *  see it paced in, else a frame's first character. */
function firstShown(text: string, ceiling: number, scan: RevealHoldScan): number {
  const first = text.search(/\S/);
  if (first === -1 || first >= ceiling) return 0;
  return ceiling > REVEAL_JOIN_CHARS || documentHidden() ? ceiling : pacedRevealStep(text, first, ceiling, 1, scan);
}

function commonPrefix(left: string, right: string, limit: number): number {
  let at = 0;
  while (at < limit && left.charCodeAt(at) === right.charCodeAt(at)) at += 1;
  return at;
}

/** Paced: `text` came in one delivery past REVEAL_REJOIN_CHARS over a backlog past it (`shown` of `ceiling`): it shows
 *  at once. */
function rejoins(entry: RevealEntry, text: string, shown: number, ceiling: number): boolean {
  const delivered = text.length - entry.text.length;
  return shown > 0 && ceiling - shown > REVEAL_REJOIN_CHARS && delivered > REVEAL_REJOIN_CHARS;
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
  const held = !live
    ? text.length
    : paced
      ? pacedRevealCeiling(text, scan)
      : revealHold(text, text.length, true, scan);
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
  if (!from) return { ...view, shown: paced ? firstShown(text, held, scan) : held, ceiling: held };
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
  if (entry && rejoins(entry, text, shown, ceiling)) shown = ceiling;
  if (shown === 0) shown = firstShown(text, ceiling, scan);
  return { ...view, shown, ceiling };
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
      frameAt: now,
      carry: 0,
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
 *  one before. `resumed`: the reveal goes on from an earlier render's, this row's or another's (a row mounting again
 *  shows what showed before). */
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
}): { text: string; revision: number; rewrites: number; draining: boolean; resumed: boolean } {
  const entering = useContext(TranscriptEnteringContext);
  const mode = paced && !reducedMotion() && entering !== true;
  const entry = key ? registry.get(key) : undefined;
  const view =
    key && (streaming || entry)
      ? revealView(key, entry, text, performance.now(), mode, streaming, entering, source)
      : null;
  const active = Boolean(key) && (streaming || Boolean(view?.draining));
  const subscribeRow = useCallback(
    (listener: () => void) => (active ? subscribe(key, listener) : () => {}),
    [key, active]
  );
  const version = useCallback(() => (active ? (registry.get(key)?.version ?? 0) : 0), [key, active]);
  useSyncExternalStore(subscribeRow, version, version);
  const committed = key ? registry.get(key) : undefined;
  const latest =
    committed !== entry && key && (streaming || committed)
      ? revealView(key, committed, text, performance.now(), mode, streaming, entering, source)
      : view;
  useLayoutEffect(() => {
    if (latest) recordReveal(key, text, latest, mode, streaming, performance.now());
  });
  let shown = text.length;
  if (latest) shown = Math.min(latest.shown, text.length);
  else if (streaming) shown = revealHold(text, text.length, true);
  const full = shown >= text.length;
  return {
    text: full ? text : text.slice(0, shown),
    revision: latest?.revision ?? 0,
    rewrites: latest?.rewrites ?? 0,
    draining: !full && Boolean(latest?.draining),
    resumed: committed !== undefined || (Boolean(key) && marks.has(key)),
  };
}
