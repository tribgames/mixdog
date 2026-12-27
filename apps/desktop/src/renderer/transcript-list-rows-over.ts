import { type MutableRefObject, useCallback, useRef } from 'react';
import type { FlowWindow, TranscriptFlowModel } from './transcript-flow-virtualizer';
import type { TranscriptRowModel } from './transcript-rows';

/** Where the row `rows[at]` stood, once it is gone: right under the nearest row over it that is still there; -1 for none. */
function placeLeft(model: TranscriptFlowModel, rows: readonly TranscriptRowModel[], at: number): number {
  for (let above = at - 1; above >= 0; above -= 1) {
    const stays = model.indexOfKey(rows[above]?.key);
    if (stays >= 0) return stays + 1;
  }
  return -1;
}

/** Reads, layout after layout, how much more stands over the rows that were in view: rows read or let go of above them, or
 *  whose text is parsed there. Null when none of those rows is left. */
export function useRowsOver({
  model,
  rowsRef,
  windowRef,
  bottomInset,
  followingRef,
  heightRef,
}: {
  model: TranscriptFlowModel;
  rowsRef: MutableRefObject<readonly TranscriptRowModel[]>;
  windowRef: MutableRefObject<FlowWindow>;
  bottomInset: MutableRefObject<number>;
  followingRef: MutableRefObject<boolean>;
  /** The viewport's height as the list last laid it out. */
  heightRef: MutableRefObject<number>;
}) {
  const markRef = useRef<{ rows: readonly TranscriptRowModel[]; at: number; above: number } | null>(null);
  return useCallback((): number | null => {
    const mark = markRef.current;
    const own = mark ? model.indexOfKey(mark.rows[mark.at]?.key) : -1;
    const stands = mark && own < 0 ? placeLeft(model, mark.rows, mark.at) : own;
    const grownOver = mark && stands >= 0 ? model.rowStart(stands) - mark.above : null;
    const start = followingRef.current
      ? model.findRowEndingAfter(model.totalExtent(bottomInset.current) - heightRef.current)
      : Math.max(0, windowRef.current.visibleStart);
    const rows = rowsRef.current;
    markRef.current = rows[start] ? { rows, at: start, above: model.rowStart(start) } : null;
    return grownOver;
  }, [bottomInset, followingRef, heightRef, model, rowsRef, windowRef]);
}
