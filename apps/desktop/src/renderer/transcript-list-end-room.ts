import { type MutableRefObject, type RefObject, useCallback, useLayoutEffect, useRef } from 'react';
import type { FlowWindow, TranscriptFlowModel } from './transcript-flow-virtualizer';
import { END_TOLERANCE_PX } from './transcript-follow-rules';
import type { TranscriptRowModel } from './transcript-rows';

/** The room under a followed transcript's rows that the strip above the composer had and gave up as it closed. A send
 *  raises the rows and the strip often closes right after it (the finished list, job or change it carried is gone): with
 *  the end taken back to the composer at once, the rows would drop by what they had just risen. They stay instead, and
 *  what comes next under them, rows or a taller dock, takes the room before it moves anything. The room the working line's
 *  row kept for a next turn that has not come goes the same way (use-conversation-rows.ts `useNextTurnRoom`), and so does what
 *  the turn's work gives up as it folds, open over its line or in the rows that go behind it (`foldEndRoom`). A layout that is no such
 *  growth (the list shown again, a view of another size, a smaller dock, the rows it stood under gone) ends it. Once the
 *  reader has left the end no layout touches it: rows, a dock or a view that change and change back would leave them at
 *  the end without it. It ends as they scroll above it, or come back to the end from above it. */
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
}) {
  const roomRef = useRef(0);
  // What folded since the last layout, not weighed yet against what grew under it.
  const foldedRef = useRef(0);
  // The first row in view and the height from its top to the rows' end when they were last laid out: rows let go of or
  // read above it, or whose text is parsed there, are no growth under the reader. With the size of the view they were laid
  // out in.
  const markRef = useRef<{ key: unknown; below: number; width: number; height: number } | null>(null);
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

  /** Takes what the rows grew by since the last layout out of the room; what folded meanwhile, and was not filled by that,
   *  adds to it. */
  const fillEndRoom = useCallback(() => {
    const folded = foldedRef.current;
    foldedRef.current = 0;
    const total = model.totalRowsHeight();
    const mark = markRef.current;
    const width = widthRef.current;
    const height = heightRef.current;
    const start = Math.max(0, windowRef.current.visibleStart);
    const first = rowsRef.current[start];
    if (roomRef.current > 0 || folded > 0) {
      const at = mark ? model.indexOfKey(mark.key) : -1;
      const sameView = mark && Math.abs(width - mark.width) < 0.5 && Math.abs(height - mark.height) < 0.5;
      if (!first) roomRef.current = 0;
      else if (reshownRef.current || at < 0 || !sameView) dropEndRoom();
      if (mark && at >= 0) giveEndRoom(Math.min(folded, mark.below - (total - model.rowStart(at))));
    }
    reshownRef.current = false;
    aboveRef.current = followingRef.current ? -roomRef.current : Math.min(aboveRef.current, aboveEnd());
    markRef.current = first ? { key: first.key, below: total - model.rowStart(start), width, height } : null;
  }, [aboveEnd, dropEndRoom, followingRef, giveEndRoom, heightRef, model, rowsRef, widthRef, windowRef]);

  return { roomRef, giveEndRoom, foldEndRoom, dropEndRoom, scrollFromEnd, leaveEndRoom, fillEndRoom };
}
