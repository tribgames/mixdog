import { useLayoutEffect, useRef, useState, type MutableRefObject, type RefObject } from 'react';
import { flushSync } from 'react-dom';
import type { TranscriptEntryWait } from '../shared/transcript-read-diagnostics';
import { syncScrollProgress } from './scroll-progress';
import { dockInsetMatches, onDockInsetLaidOut, transcriptDockInset } from './transcript-list-dock-inset';
import { TRANSCRIPT_ENTRY_LAYOUT_ATTRIBUTE, TRANSCRIPT_RELEARN_ATTRIBUTE } from './transcript-virtual-cache';
import { transcriptScrollPosition } from './use-transcript-follow';

const readerPlaced = () => true;
const notAsking = () => false;

/** How long a visit stays hidden on what settles its rows' boxes (a parse, a relearn, the dock's inset, a font, the
 *  list's layout, older pages filling the view) before it is shown as it stands; past the entry's `entry-waiting` record
 *  (use-conversation-timeline.ts `TRANSCRIPT_ENTRY_REPORT_MS`), so the waits are on file first. Where the reader is put
 *  is never given up on: shown elsewhere, the rows would jump once it lands. */
export const TRANSCRIPT_REVEAL_SETTLE_BOUND_MS = 6_000;
export const TRANSCRIPT_REVEAL_READER_BOUND_MS = 2_500;
const READER_RETRY_PIN_MS = [250, 800, 1_500] as const;

/** A body still to parse (a reply's Markdown), not a turn's changes read: those draw from the turn's records. */
export const BODY_PENDING = '[data-transcript-pending]:not([data-transcript-pending="read"])';
// A reply still streaming: its box changes for as long as it streams, and is never waited for.
const STREAMING = '.message.streaming';
const ROW = '.transcript-virtual-row';

/** Whether a row under `space` that is not streaming still waits for its body, in view of `root`, or also below it
 *  (`below`: rows whose growth moves where a place below can be reached). */
export function bodyPendingInView(root: HTMLElement, space: HTMLElement, below = false): boolean {
  const markers = space.querySelectorAll(BODY_PENDING);
  if (markers.length === 0) return false;
  const view = root.getBoundingClientRect();
  const bottom = view.bottom - transcriptDockInset(root);
  for (const marker of markers) {
    const row = marker.closest<HTMLElement>(ROW);
    if (!row || row.querySelector(STREAMING)) continue;
    const box = row.getBoundingClientRect();
    if (box.bottom > view.top && (below || box.top < bottom)) return true;
  }
  return false;
}

// What in a row sets its own face: the row's, code's, and math's (each KaTeX glyph run sets its family by class, on the
// innermost span holding its text).
const FACES = 'code, pre, kbd, samp, .katex span:not(:has(*))';

/** Whether a font the rows in view of `root` set their text in is still loading (or not yet asked for): a face that
 *  lands wraps them anew. Fonts loading for anything else (another surface, a subset none of their text uses) hold
 *  nothing. */
function fontLoadingInView(root: HTMLElement, space: HTMLElement): boolean {
  const fonts = document.fonts;
  if (fonts?.status !== 'loading' || typeof fonts.check !== 'function') return false;
  const view = root.getBoundingClientRect();
  const bottom = view.bottom - transcriptDockInset(root);
  for (const row of space.querySelectorAll<HTMLElement>(ROW)) {
    const box = row.getBoundingClientRect();
    if (box.bottom <= view.top || box.top >= bottom) continue;
    for (const element of [row, ...row.querySelectorAll<HTMLElement>(FACES)]) {
      const text = element.textContent;
      if (!text) continue;
      const style = getComputedStyle(element);
      try {
        if (!fonts.check(`${style.fontStyle} ${style.fontWeight} ${style.fontSize} ${style.fontFamily}`, text))
          return true;
      } catch {
        // A face the check cannot parse is no font it can say is loading.
      }
    }
  }
  return false;
}

/**
 * A timeline (a list mounted for `identity`) is shown, at each visit (each time its pane puts it up), once its rows are
 * mounted where they rest: its reader is where the visit puts it (on the end, or on the row of its place: the list's
 * own layout pass, with no offset still owed), the rows in view hold their final boxes (no body to parse, no size to
 * relearn, the dock's height of that layout pass taken as the list's inset, no font their text uses loading), and its
 * rows fill the view or no read of older rows is still to bring more (`growing`, `asking`): the rows that fill the view
 * are shown in one commit. The same holds whether the pane still shows the conversation it leaves or has put this one's
 * loading state up. A visit to a timeline kept mounted is looked at in its own commit, before it paints: one whose rows
 * kept their boxes is shown in the frame of the switch, one that must lay out again (the pane resized, the text size
 * changed while away) once it has. What changes only out of view, or arrives later (a body parsed above the view, a
 * page of older rows above a full view, a dock band whose read answers, the dock's height moving on), is not waited
 * for: the list keeps its reader's anchor, or its end, as each lands (TranscriptList.tsx). Elapsed time presents a view
 * only past `TRANSCRIPT_REVEAL_SETTLE_BOUND_MS`, and never before its reader is placed. No scroll is written here.
 */
export function useTranscriptReveal({
  identity,
  visit = 0,
  enabled,
  draft,
  viewport,
  content,
  hasScrollGesture,
  pinned = false,
  placed = readerPlaced,
  retryPin,
  provisional = false,
  waits,
  reentry = null,
  growing = false,
  asking = notAsking,
}: {
  identity: string;
  /** Counts the times the pane put the timeline up to be presented: each is shown once it rests. */
  visit?: number;
  /** The timeline follows its end: its end pin must have landed. */
  pinned?: boolean;
  /** A timeline off its end: its reader is on the row the visit puts it on. */
  placed?: () => boolean;
  /** Re-requests the list's end pin when a pinned visit stalls on `reader`. */
  retryPin?: () => void;
  /** True while showing a provisional stored preview: reveal stays held until the authoritative live frame arrives, also
   *  for a timeline shown before. */
  provisional?: boolean;
  /** Written at each look with what holds the visit (read by the entry's diagnostic, never by the reveal); null before
   *  the visit's first look. */
  waits?: MutableRefObject<TranscriptEntryWait[] | null>;
  /** Names a visit that puts the reader on a record the rows held do not show: the timeline is revealed anew for it, once
   *  its reader is placed there. Null for any other visit. */
  reentry?: string | null;
  /** A read of older rows is out: its page lands above the rows shown. */
  growing?: boolean;
  /** A read of older rows may still be asked for the rows shown (read at each look). While either holds and the rows do
   *  not fill the view, the timeline is not shown: the rows that fill it are on their way, and are shown with it. The
   *  read's answer, whatever it is, looks again; one that never comes fails at its bound (protocol-client
   *  `TRANSCRIPT_WINDOW_TIMEOUT_MS`), and the rows in hand are shown. */
  asking?: () => boolean;
  enabled: boolean;
  draft: boolean;
  viewport: RefObject<HTMLDivElement | null>;
  content: RefObject<HTMLDivElement | null>;
  hasScrollGesture(): boolean;
}): boolean {
  const visitKey = `${identity}\n${visit}`;
  const [revealedTimeline, setRevealedTimeline] = useState(draft ? visitKey : '');
  const [currentTimeline, setCurrentTimeline] = useState(visitKey);
  const [currentEntry, setCurrentEntry] = useState(reentry);
  // Another timeline (its list mounts anew), another visit of it, or a stored preview put in place of the rows shown, is
  // revealed anew.
  if (currentTimeline !== visitKey || (provisional && revealedTimeline !== '')) {
    setCurrentTimeline(visitKey);
    setRevealedTimeline('');
  }
  if (currentEntry !== reentry) {
    setCurrentEntry(reentry);
    if (reentry !== null) setRevealedTimeline('');
  }
  // Read at the commit's microtask and at each frame: where the reader must be.
  const pinnedRef = useRef(pinned);
  pinnedRef.current = pinned;
  const placedRef = useRef(placed);
  placedRef.current = placed;
  const retryPinRef = useRef(retryPin);
  retryPinRef.current = retryPin;
  const growingRef = useRef(growing);
  growingRef.current = growing;
  const askingRef = useRef(asking);
  askingRef.current = asking;
  /** When this visit's rows were first looked at: its settle bound counts from there. */
  const lookedSince = useRef({ key: '', at: 0 });
  const pinRetries = useRef({ key: '', count: 0 });
  useLayoutEffect(() => {
    if (revealedTimeline === visitKey) return undefined;
    if (waits) waits.current = null;
    if (draft) {
      setRevealedTimeline(visitKey);
      return undefined;
    }
    if (!enabled || provisional) return undefined;
    const lookKey = `${visitKey}\n${reentry ?? ''}`;
    if (lookedSince.current.key !== lookKey) lookedSince.current = { key: lookKey, at: performance.now() };
    if (pinRetries.current.key !== lookKey) pinRetries.current = { key: lookKey, count: 0 };
    let frame = 0;
    let cancelled = false;
    // A gesture still under way when the visit began was made on an earlier one (the reader scrolled, then switched
    // away and back within its window): it owns nothing of this visit. Once it ends, a gesture made now does.
    let earlierGesture = hasScrollGesture();
    /** What still holds the visit, by name; null once nothing does. */
    const holding = (root: HTMLElement, space: HTMLElement): TranscriptEntryWait | null => {
      const position = transcriptScrollPosition(root);
      const elapsed = performance.now() - lookedSince.current.at;
      const set = pinnedRef.current
        ? position.maxScrollTop - position.top <= 1 || root.scrollHeight - root.clientHeight - root.scrollTop <= 1
        : placedRef.current();
      if (!set) {
        if (elapsed >= TRANSCRIPT_REVEAL_READER_BOUND_MS) {
          if (pinnedRef.current) {
            root.scrollTop = Math.max(0, root.scrollHeight - root.clientHeight);
          }
          return null;
        }
        const retryAt = READER_RETRY_PIN_MS[pinRetries.current.count];
        if (pinnedRef.current && retryAt !== undefined && elapsed >= retryAt) {
          pinRetries.current.count += 1;
          retryPinRef.current?.();
        }
        return 'reader';
      }
      if (elapsed >= TRANSCRIPT_REVEAL_SETTLE_BOUND_MS) return null;
      if (position.maxScrollTop < 1 && (growingRef.current || askingRef.current())) return 'read-older';
      if (root.hasAttribute(TRANSCRIPT_RELEARN_ATTRIBUTE)) return 'relearn';
      if (!dockInsetMatches(root)) return 'dock-inset';
      if (bodyPendingInView(root, space)) return 'parse';
      if (space.getAttribute(TRANSCRIPT_ENTRY_LAYOUT_ATTRIBUTE) === 'pending') return 'layout';
      if (fontLoadingInView(root, space)) return 'font';
      return null;
    };
    /** The reader is where the visit puts it (on the end, by the list's own extent, or by the document's while the list
     *  still holds the viewport height it first observed; or on its place's row), a reader who scrolls in this visit
     *  owning it, and the rows in view rest at their final boxes. */
    const positioned = (): boolean => {
      const root = viewport.current;
      const space = content.current;
      if (!root || !space) {
        if (waits) waits.current = ['refs'];
        return false;
      }
      const gesture = hasScrollGesture();
      if (!gesture) earlierGesture = false;
      else if (!earlierGesture) return true;
      const wait = holding(root, space);
      if (waits) waits.current = wait ? [wait] : null;
      return wait === null;
    };
    const reveal = () => {
      cancelled = true;
      cancelAnimationFrame(frame);
      // The edge fades show the position the visit is put up at, not the one before the commit placed it.
      if (viewport.current) syncScrollProgress(viewport.current);
      // Committed before this frame paints: a scheduled update landed after it, a blank (hidden) frame.
      flushSync(() => setRevealedTimeline(visitKey));
    };
    const look = () => {
      if (cancelled) return;
      if (positioned()) reveal();
      else frame = requestAnimationFrame(look);
    };
    // The commit's own position is read once its microtasks (the end pin, the dock's inset) ran: shown before it paints.
    queueMicrotask(() => {
      if (!cancelled && positioned()) reveal();
    });
    frame = requestAnimationFrame(look);
    // A frame's look runs before its layout, against a dock that may be moving (a card arriving, a band closing): the
    // list takes the dock's height of each pass in its own observer, and the visit is looked at there too, so a moving
    // dock holds it no longer than that pass.
    const root = viewport.current;
    const stopInset = root
      ? onDockInsetLaidOut(root, () => {
          if (!cancelled && positioned()) reveal();
        })
      : null;
    return () => {
      cancelled = true;
      cancelAnimationFrame(frame);
      stopInset?.();
    };
  }, [content, draft, enabled, hasScrollGesture, provisional, reentry, revealedTimeline, viewport, visitKey, waits]);
  return draft || !enabled || revealedTimeline === visitKey;
}
