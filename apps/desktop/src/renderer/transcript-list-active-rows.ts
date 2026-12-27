import { useMemo, useRef } from 'react';
import { holdsWaitingAskUser } from './ask-user-record';
import { keptFrom } from './list-carry';
import type { FlowWindow } from './transcript-flow-virtualizer';
import type { TranscriptRowModel } from './transcript-rows';

// What plays on in a mounted row, and what is left undrawn in one while it is out of view.
const PLAYS_OR_UNDRAWN = 'audio, video, iframe, .tool-code-window[data-away]';

/** Whether the rows `win` mounts in `space` can stay mounted out of sight and be shown again as they are: none runs a
 *  clock (a room's rows do) or plays anything, and all of each is drawn (a reply's own blocks return as it is shown,
 *  markdown-block-parking.ts). */
export function rowsStandStill(
  rows: readonly TranscriptRowModel[],
  win: Pick<FlowWindow, 'start' | 'end'>,
  space: Element | null
): boolean {
  if (win.start < 0 || !space || space.querySelector(PLAYS_OR_UNDRAWN)) return false;
  return !rows.slice(win.start, win.end + 1).some((row) => 'item' in row && row.item?.room);
}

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
      const works =
        (row._tag === 'Thinking' && row.active) ||
        (row._tag === 'AssistantPart' && row.live) ||
        (row._tag === 'TurnWork' && row.line);
      if (works || (row._tag === 'ToolActivity' && row.items.some(holdsWaitingAskUser))) {
        held.push(index);
      }
    }
    read.current = { rows, indexes: held };
    return held;
  }, [rows]);
  activeIndexesRef.current = activeIndexes;
  return activeIndexesRef;
}
