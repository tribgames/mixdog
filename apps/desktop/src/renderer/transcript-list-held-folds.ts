import { type MutableRefObject, useCallback, useRef } from 'react';
import type { TranscriptFlowModel } from './transcript-flow-virtualizer';
import { holdHeight } from './transcript-height-motion';
import { endRowOnPixel, rowBox } from './transcript-list-geometry';
import type { TranscriptRowModel, TurnWorkRow } from './transcript-rows';

/** The place of the reply being written at the end of the rows that stay, or -1. One the turn's work already goes on after is
 *  written, though its message is not over: the calls stand behind the line over it, and may take long to be made. */
export function replyWritten(rows: readonly TranscriptRowModel[], leaving: ReadonlySet<unknown>): number {
  const at = rows.findLastIndex((row) => row._tag !== 'Thinking' && !leaving.has(row.key));
  const last = rows[at];
  if (last?._tag !== 'AssistantPart' || !last.live) return -1;
  const line = rows.findLast((row): row is TurnWorkRow => row._tag === 'TurnWork' && row.line === true);
  return line && !line.writing ? -1 : at;
}

/** What each fold over a reply being written gives up now, and what is to stand from the top of its row to the rows' end from
 *  then on. `folds`, from the top down: the row each is in, how tall it stands, and what stands from there to the end now
 *  (`under`) and is to (`stands`). */
export function heldFoldCuts(
  folds: readonly { row: number; under: number; stands: number; stood: number }[]
): { cut: number; stands: number }[] {
  let at = -1;
  let paid = 0;
  /** Of that, by the rows over the one at `at`: what came under both is paid for, and stands under this one too. */
  let over = 0;
  return folds.map((fold) => {
    if (fold.row !== at) over = paid;
    at = fold.row;
    const under = fold.under - (paid - over);
    const stands = Math.min(fold.stands + over, Math.max(fold.stands, under));
    const cut = Math.max(0, Math.min(fold.stood, under - stands));
    paid += cut;
    return { cut, stands };
  });
}

/** What folds over a reply being written (the words before it, the work over its line) goes as the reply comes into
 *  its place, line for line: shut by the clock, it would take the rows one way and the reply's lines bring them back. What
 *  the reply leaves of it once it is written eases shut. */
export function useHeldFolds({
  model,
  rowsRef,
  leavingRef,
  rowElementsRef,
  exactRowHeightsRef,
  easingRowsRef,
  onEases,
}: {
  model: TranscriptFlowModel;
  rowsRef: MutableRefObject<readonly TranscriptRowModel[]>;
  leavingRef: MutableRefObject<ReadonlySet<unknown>>;
  rowElementsRef: MutableRefObject<Map<unknown, HTMLDivElement>>;
  exactRowHeightsRef: MutableRefObject<Map<unknown, number>>;
  easingRowsRef: MutableRefObject<Map<unknown, Set<HTMLElement>>>;
  /** What is left of a fold held so far eases shut from now on. */
  onEases: (box: HTMLElement) => void;
}) {
  /** Each box folding, and how far the rows' end is to stand under the top of its row (undefined: not laid out since). */
  const foldsRef = useRef(new Map<HTMLElement, number | undefined>());
  /** What the reader has just shut. */
  const pressedRef = useRef(new Set<HTMLElement>());
  const endRef = useRef(0);
  /** How far the rows' end stood under the top of each mounted row as they were last laid out. */
  const underRef = useRef(new Map<unknown, number>());
  const filledRef = useRef(false);

  /** Holds `box` where it stands over a reply being written; false where it does not. */
  const holdFold = useCallback(
    (box: HTMLElement): boolean => {
      const index = Number(box.closest<HTMLElement>('.transcript-virtual-row')?.dataset.index);
      if (!(index < replyWritten(rowsRef.current, leavingRef.current))) return false;
      foldsRef.current.set(box, undefined);
      return true;
    },
    [leavingRef, rowsRef]
  );

  /** The room the rows took in the commit that shuts `box` (the step over what stays) comes out of it, and it eases on from
   *  there: the rows over both would go up for it and then come down. */
  const payFold = useCallback((box: HTMLElement) => {
    pressedRef.current.add(box);
  }, []);

  /** Takes up to `px` off the fold in `box`, in the row `el` of `key`; answers how much. */
  const cutFold = useCallback(
    (box: HTMLElement, el: HTMLDivElement, key: unknown, stood: number, px: number): number => {
      const came = Math.min(stood, px);
      if (came < 0.01) return 0;
      filledRef.current = true;
      holdHeight(box, stood - came);
      const painted = rowBox(el);
      const size = endRowOnPixel(el, painted);
      if (easingRowsRef.current.has(key)) {
        model.setEasingSize(key, (model.measuredSize(key) ?? size) - came, size);
      } else {
        exactRowHeightsRef.current.set(key, painted.height);
        model.setMeasuredSize(key, size);
      }
      return came;
    },
    [easingRowsRef, exactRowHeightsRef, model]
  );

  /** Gives what the reply took since the last layout out of the folds over it, or lets them ease where none is written. */
  const settleFolds = useCallback(() => {
    const folds = foldsRef.current;
    const rows = rowsRef.current;
    let grown = pressedRef.current.size > 0 ? model.totalRowsHeight() - endRef.current : 0;
    // From the last one up: the rows the reader shuts go from their foot.
    for (const box of [...pressedRef.current].reverse()) {
      const el = box.closest<HTMLDivElement>('.transcript-virtual-row');
      const key = rows[Number(el?.dataset.index)]?.key;
      const stood = grown > 0 && el && rowElementsRef.current.get(key) === el ? holdHeight(box, Infinity) : undefined;
      if (!el || stood === undefined) continue;
      grown -= cutFold(box, el, key, stood, grown);
      holdHeight(box, null);
    }
    pressedRef.current.clear();
    const reply = folds.size > 0 ? replyWritten(rows, leavingRef.current) : -1;
    const held: { box: HTMLElement; el: HTMLDivElement; row: number; under: number; stands: number; stood: number }[] =
      [];
    for (const [box, room] of folds) {
      const el = box.closest<HTMLDivElement>('.transcript-virtual-row');
      const row = Number(el?.dataset.index);
      const key = rows[row]?.key;
      const over = el !== null && row < reply && rowElementsRef.current.get(key) === el;
      const stood = holdHeight(box, over ? Infinity : null);
      if (!over || stood === undefined) {
        if (stood !== undefined) onEases(box);
        folds.delete(box);
        continue;
      }
      const under = model.totalRowsHeight() - model.rowStart(row);
      held.push({ box, el, row, under, stands: room ?? underRef.current.get(key) ?? under, stood });
    }
    held.sort((a, b) => a.row - b.row);
    for (const [at, { cut, stands }] of heldFoldCuts(held).entries()) {
      const { box, el, row, stood } = held[at] as (typeof held)[number];
      folds.set(box, stands);
      cutFold(box, el, rows[row]?.key, stood, cut);
    }
    endRef.current = model.totalRowsHeight();
    underRef.current.clear();
    for (const key of rowElementsRef.current.keys())
      underRef.current.set(key, endRef.current - model.rowStart(model.indexOfKey(key)));
  }, [cutFold, leavingRef, model, onEases, rowElementsRef, rowsRef]);

  /** Whether a fold gave room since last asked. */
  const takeFilled = useCallback(() => {
    const filled = filledRef.current;
    filledRef.current = false;
    return filled;
  }, []);

  return { holdFold, payFold, settleFolds, takeFilled };
}
