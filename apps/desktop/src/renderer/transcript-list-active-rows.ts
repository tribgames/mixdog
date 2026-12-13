import { useMemo, useRef } from 'react';
import { holdsWaitingAskUser } from './ask-user-record';
import { keptFrom } from './list-carry';
import type { TranscriptRowModel } from './transcript-rows';

/** Indexes of the rows the window keeps mounted wherever the reader is: active rows and tool rounds holding a waiting
 *  question (TranscriptList.tsx `pinnedOutside`). */
export function useActiveRowIndexes(rows: readonly TranscriptRowModel[]) {
  const activeIndexesRef = useRef<number[]>([]);
  const read = useRef<{ rows: readonly TranscriptRowModel[]; indexes: number[] } | null>(null);
  const activeIndexes = useMemo(() => {
    const prior = read.current;
    const kept = prior ? keptFrom(rows, prior.rows) : 0;
    const held: number[] = [];
    for (let at = 0; prior && at < prior.indexes.length && (prior.indexes[at] as number) < kept; at += 1) {
      held.push(prior.indexes[at] as number);
    }
    for (let index = kept; index < rows.length; index += 1) {
      const row = rows[index] as TranscriptRowModel;
      if (('active' in row && row.active) || (row._tag === 'ToolActivity' && row.items.some(holdsWaitingAskUser))) {
        held.push(index);
      }
    }
    read.current = { rows, indexes: held };
    return held;
  }, [rows]);
  activeIndexesRef.current = activeIndexes;
  return activeIndexesRef;
}
