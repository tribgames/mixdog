import { type MutableRefObject, type RefObject, useCallback, useLayoutEffect, useRef } from 'react';
import type { FlowWindow, TranscriptFlowModel } from './transcript-flow-virtualizer';
import { END_TOLERANCE_PX } from './transcript-follow-rules';
import { heightMotionLeft } from './transcript-height-motion';
import type { TranscriptRowModel } from './transcript-rows';

/** Where the row `rows[at]` stood, once it is gone: right under the nearest row over it that is still there; -1 for none. */
function placeLeft(model: TranscriptFlowModel, rows: readonly TranscriptRowModel[], at: number): number {
  for (let above = at - 1; above >= 0; above -= 1) {
    const stays = model.indexOfKey(rows[above]?.key);
    if (stays >= 0) return stays + 1;
  }
  return -1;
}

/** The room under a followed transcript's rows that the working line's row kept for a next turn that has not come
 *  (use-conversation-rows.ts `useNextTurnRoom`), or that the turn's work gave up as it folded, open over its line or in the
 *  rows that go behind it (`foldEndRoom`). The rows stay where they are as that goes, and then come down to the end in one
 *  motion; a reply being written takes the room up instead, and what is left once it is written goes. A layout that is no
 *  such growth (the list shown again, a view of another size, the rows it stood under gone) ends it at once. Once the reader
 *  has left the end no layout touches it: rows, a dock or a view that change and change back would leave them at the end
 *  without it. It ends as they scroll above it, or come back to the end from above it. */
export function useEndRoom({
  model,
  rowsRef,
  windowRef,
  viewport,
  bottomInset,
  followingRef,
  widthRef,
  heightRef,
  topRef,
  readScrollInset,
  shown,
  layOut,
}: {
  model: TranscriptFlowModel;
  rowsRef: MutableRefObject<readonly TranscriptRowModel[]>;
  windowRef: MutableRefObject<FlowWindow>;
  viewport: RefObject<HTMLDivElement | null>;
  bottomInset: MutableRefObject<number>;
  followingRef: MutableRefObject<boolean>;
  /** The viewport's size as the list last laid it out. */
  widthRef: MutableRefObject<number>;
  heightRef: MutableRefObject<number>;
  /** The offset the list last saw or wrote. */
  topRef: MutableRefObject<number | null>;
  /** From the top of the scrolled content to the rows. */
  readScrollInset: () => number;
  shown: boolean;
  /** Puts the room of an easing frame on the page. */
  layOut: MutableRefObject<() => void>;
}) {
  const roomRef = useRef(0);
  // A line the reader pressed stands on some of the room.
  const heldRef = useRef(false);
  // What folded since the last layout, not weighed yet against what grew under it.
  const foldedRef = useRef(0);
  // The rows as they were last laid out, the first of them in view (`at`), the height over it and from its top to their end:
  // rows let go of or read above it, or whose text is parsed there, are no growth under the reader. With the size of the view
  // they were laid out in.
  const markRef = useRef<{
    rows: readonly TranscriptRowModel[];
    at: number;
    above: number;
    below: number;
    width: number;
    height: number;
  } | null>(null);
  const reshownRef = useRef(false);
  useLayoutEffect(() => {
    reshownRef.current = shown;
  }, [shown]);

  // How far above the end the reader would stand without the room: by their own scroll alone, and never further than a
  // layout since has had them.
  const aboveRef = useRef(0);
  const aboveEnd = useCallback(
    () =>
      readScrollInset() +
      model.totalExtent(bottomInset.current) -
      heightRef.current -
      (topRef.current ?? viewport.current?.scrollTop ?? 0),
    [bottomInset, heightRef, model, readScrollInset, topRef, viewport]
  );

  /** The room grows by `px`, or is taken up by as much (`px` below 0). */
  const giveEndRoom = useCallback(
    (px: number) => {
      if (followingRef.current) roomRef.current = Math.max(0, roomRef.current + px);
    },
    [followingRef]
  );
  const foldEndRoom = useCallback((px: number) => {
    foldedRef.current += px;
  }, []);
  const dropEndRoom = useCallback(() => {
    if (followingRef.current) roomRef.current = 0;
  }, [followingRef]);

  /** The reader scrolled up by `px` (below 0: down). */
  const scrollFromEnd = useCallback((px: number) => {
    aboveRef.current += px;
  }, []);

  /** Ends the room when the reader is above it; true when it did. */
  const leaveEndRoom = useCallback((): boolean => {
    if (roomRef.current === 0 || (followingRef.current ? aboveEnd() : aboveRef.current) <= END_TOLERANCE_PX)
      return false;
    roomRef.current = 0;
    return true;
  }, [aboveEnd, followingRef]);

  /** Cancels the frame the room eases by; null while it does not. */
  const cancelEaseRef = useRef<(() => void) | null>(null);
  /** The room as it was last eased to. */
  const easedRef = useRef(0);
  const stopEase = useCallback(() => {
    cancelEaseRef.current?.();
    cancelEaseRef.current = null;
  }, []);
  useLayoutEffect(() => {
    if (!shown) stopEase();
    return stopEase;
  }, [shown, stopEase]);

  /** The rows come down to the end, once the words still being revealed have taken up what they need of it. `held`: also for
   *  a reader who has left the end. */
  const easeRoom = useCallback(
    (held = false) => {
      stopEase();
      const view = viewport.current?.ownerDocument.defaultView;
      if (roomRef.current === 0 || !view) return;
      let from = roomRef.current;
      let start = view.performance.now();
      easedRef.current = from;
      const nextFrame = () => {
        const frame = view.requestAnimationFrame(step);
        cancelEaseRef.current = () => view.cancelAnimationFrame(frame);
      };
      const step = (now: number) => {
        cancelEaseRef.current = null;
        if (!held && !followingRef.current) return;
        if (viewport.current?.querySelector('.message.streaming')) {
          from = roomRef.current;
          start = now;
          easedRef.current = from;
          if (from > 0) nextFrame();
          return;
        }
        roomRef.current = Math.min(roomRef.current, from * heightMotionLeft(view, start, now));
        easedRef.current = roomRef.current;
        if (roomRef.current > 0) nextFrame();
        layOut.current();
      };
      nextFrame();
    },
    [followingRef, layOut, stopEase, viewport]
  );
  /** Takes what the rows grew by since the last layout out of the room; what folded meanwhile, and was not filled by that,
   *  adds to it. Returns how much more stands over the rows that were in view; null when none of them is left. */
  const fillEndRoom = useCallback((): number | null => {
    const folded = foldedRef.current;
    foldedRef.current = 0;
    const total = model.totalRowsHeight();
    const mark = markRef.current;
    const width = widthRef.current;
    const height = heightRef.current;
    const rows = rowsRef.current;
    /** How far above the view's top the rows begin, followed to an end with no room under it. */
    const over = model.totalExtent(bottomInset.current) - height;
    const own = mark ? model.indexOfKey(mark.rows[mark.at]?.key) : -1;
    const stands = mark && own < 0 ? placeLeft(model, mark.rows, mark.at) : own;
    const grownOver = mark && stands >= 0 ? model.rowStart(stands) - mark.above : null;
    if (roomRef.current > 0 || folded > 0) {
      const at = folded > 0 ? stands : own;
      const sameView = mark && Math.abs(width - mark.width) < 0.5 && Math.abs(height - mark.height) < 0.5;
      if (rows.length === 0) roomRef.current = 0;
      else if (reshownRef.current || at < 0 || !sameView) dropEndRoom();
      if (mark && at >= 0) {
        // What filled the view to its top is gone: the line it folded behind, or else the row over it, comes into view.
        const seen = rows[at]?._tag === 'TurnWork' ? at : at - 1;
        const most = own < 0 ? model.rowStart(seen) - over - roomRef.current : folded;
        giveEndRoom(Math.min(folded, most, mark.below - (total - model.rowStart(at))));
      }
    }
    if (roomRef.current === 0) heldRef.current = false;
    reshownRef.current = false;
    aboveRef.current = followingRef.current ? -roomRef.current : Math.min(aboveRef.current, aboveEnd());
    // The window tells the rows in view as they were estimated, and of no room under them.
    const start = followingRef.current
      ? model.findRowEndingAfter(over + roomRef.current)
      : Math.max(0, windowRef.current.visibleStart);
    const above = model.rowStart(start);
    markRef.current = rows[start] ? { rows, at: start, above, below: total - above, width, height } : null;
    if (!followingRef.current || heldRef.current || roomRef.current === 0) return grownOver;
    // A reply being written goes on into the room; nothing else takes it up in time.
    const last = rows.findLast((row) => row._tag !== 'Thinking');
    if (last?._tag === 'AssistantPart' && last.live) stopEase();
    else if (!cancelEaseRef.current || roomRef.current > easedRef.current) easeRoom();
    return grownOver;
  }, [
    aboveEnd,
    bottomInset,
    dropEndRoom,
    easeRoom,
    followingRef,
    giveEndRoom,
    heightRef,
    model,
    rowsRef,
    stopEase,
    widthRef,
    windowRef,
  ]);

  /** The room grows by `px` for a line that is to stay where the reader pressed it, following or not. */
  const holdEndRoom = useCallback(
    (px: number) => {
      stopEase();
      roomRef.current += px;
      heldRef.current = true;
    },
    [stopEase]
  );

  /** That line is let go: the rows come down to the end, as they would have with the rows that eased shut. */
  const easeHeldRoom = useCallback(() => {
    if (cancelEaseRef.current || !heldRef.current) return;
    heldRef.current = false;
    easeRoom(true);
  }, [easeRoom]);

  return {
    roomRef,
    giveEndRoom,
    holdEndRoom,
    easeHeldRoom,
    foldEndRoom,
    scrollFromEnd,
    leaveEndRoom,
    fillEndRoom,
  };
}
