import { useLayoutEffect, useRef, useState, type MutableRefObject, type RefObject } from 'react';
import { flushSync } from 'react-dom';
import type { TranscriptEntryWait } from '../shared/transcript-read-diagnostics';
import { transcriptScrollPosition } from './use-transcript-follow';

const readerPlaced = () => true;
const notAsking = () => false;

/**
 * A timeline (a list mounted for `identity`) is shown once its rows are mounted, its reader is where its entry puts it
 * (on the end, or on the row of its place: the list's own layout pass), and its rows fill the view or no read of older
 * rows is still to bring more (`growing`, `asking`): the rows that fill the view are shown in one commit. Once shown,
 * it stays shown for as long as it is that timeline: put up again (a return to a list kept mounted), it is drawn at
 * once from the rows it holds, at their remembered sizes and its reader's place, and is not hidden for the visit,
 * unless the visit puts its reader on a record those rows do not hold (`reentry`). What only changes the rows' sizes or
 * the extent afterwards is not waited for (a body parsed, a font, the dock, a page of older rows above a full view,
 * rows that came while away): the list keeps its reader's anchor as each lands (TranscriptList.tsx). No elapsed time
 * presents a view. No scroll is written here.
 */
export function useTranscriptReveal({
  identity,
  enabled,
  draft,
  viewport,
  content,
  hasScrollGesture,
  pinned = false,
  placed = readerPlaced,
  provisional = false,
  waits,
  reentry = null,
  growing = false,
  asking = notAsking,
}: {
  identity: string;
  /** The timeline follows its end: its end pin must have landed. */
  pinned?: boolean;
  /** A timeline off its end: its reader is on the row the visit puts it on. */
  placed?: () => boolean;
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
  const [revealedTimeline, setRevealedTimeline] = useState(draft ? identity : '');
  const [currentTimeline, setCurrentTimeline] = useState(identity);
  const [currentEntry, setCurrentEntry] = useState(reentry);
  // Another timeline (its list mounts anew), or a stored preview put in place of the rows shown, is revealed anew.
  if (currentTimeline !== identity || (provisional && revealedTimeline !== '')) {
    setCurrentTimeline(identity);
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
  const growingRef = useRef(growing);
  growingRef.current = growing;
  const askingRef = useRef(asking);
  askingRef.current = asking;
  useLayoutEffect(() => {
    if (revealedTimeline === identity) return undefined;
    if (waits) waits.current = null;
    if (draft) {
      setRevealedTimeline(identity);
      return undefined;
    }
    if (!enabled || provisional) return undefined;
    let frame = 0;
    let cancelled = false;
    /** The reader is where the entry puts it: on the end (by the list's own extent, or by the document's while the
     *  list still holds the viewport height it first observed), or on its place's row; a reader who scrolls owns it. */
    const positioned = (): boolean => {
      const root = viewport.current;
      if (!root || !content.current) {
        if (waits) waits.current = ['refs'];
        return false;
      }
      if (hasScrollGesture()) return true;
      const position = transcriptScrollPosition(root);
      const set = pinnedRef.current
        ? position.maxScrollTop - position.top <= 1 || root.scrollHeight - root.clientHeight - root.scrollTop <= 1
        : placedRef.current();
      if (!set) {
        if (waits) waits.current = ['reader'];
        return false;
      }
      const filling = position.maxScrollTop < 1 && (growingRef.current || askingRef.current());
      if (filling && waits) waits.current = ['read-older'];
      return !filling;
    };
    const reveal = () => {
      cancelled = true;
      cancelAnimationFrame(frame);
      // Committed before this frame paints: a scheduled update landed after it, a blank (hidden) frame.
      flushSync(() => setRevealedTimeline(identity));
    };
    const look = () => {
      if (cancelled) return;
      if (positioned()) reveal();
      else frame = requestAnimationFrame(look);
    };
    // The commit's own position is read once its microtasks (the end pin) ran: shown before it paints.
    queueMicrotask(() => {
      if (!cancelled && positioned()) reveal();
    });
    frame = requestAnimationFrame(look);
    return () => {
      cancelled = true;
      cancelAnimationFrame(frame);
    };
  }, [content, draft, enabled, hasScrollGesture, identity, provisional, revealedTimeline, viewport, waits]);
  return draft || !enabled || revealedTimeline === identity;
}
