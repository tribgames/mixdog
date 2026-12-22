import { useCallback, useMemo, useState } from 'react';
import type { TranscriptRowModel } from './transcript-rows';
import { flattenedToolActivityItems } from './transcript-tool-core';

const NONE: ReadonlySet<unknown> = new Set();

type Key = TranscriptRowModel['key'];
type Leaving = ReadonlyMap<unknown, { row: TranscriptRowModel; under: readonly Key[] }>;

/** The calls the rows show, by the id of the row each stands for. */
const callIds = (rows: readonly TranscriptRowModel[]): string[] =>
  rows.flatMap((row) =>
    row._tag === 'ToolActivity' ? flattenedToolActivityItems(row.items).map((call) => String(call.rowId ?? call.id)) : []
  );

/** A tool row that goes with its calls: the model started them and withdrew them before any was committed. One whose
 *  calls `rows` still shows only changed its row. */
function withdrawn(row: TranscriptRowModel, rows: readonly TranscriptRowModel[]): boolean {
  if (row._tag !== 'ToolActivity') return false;
  if (!flattenedToolActivityItems(row.items).every((call) => call.provisional === true)) return false;
  const shown = new Set(callIds(rows));
  return !callIds([row]).some((id) => shown.has(id));
}

/** A queued or steering prompt the turn takes away, the gap it stood under, a withdrawn tool row, or the band's room no
 *  turn came for: it eases shut where it stood instead of leaving in one step. */
function leavesEased(
  previous: readonly TranscriptRowModel[],
  at: number,
  rows: readonly TranscriptRowModel[],
  gone: (key: Key) => boolean
): boolean {
  const row = previous[at];
  if (row?._tag === 'UserMessage') return Boolean(row.item.steer);
  if (row?._tag === 'Thinking') return row.active === false;
  if (row && withdrawn(row, rows)) return true;
  const next = previous[at + 1];
  return row?._tag === 'TurnGap' && next?._tag === 'UserMessage' && Boolean(next.item.steer) && gone(next.key);
}

/** The rows leaving once `previous` gives way to `rows`: those still leaving that have not come back, and each eased
 *  row `rows` no longer has, with the rows it stood under, nearest first, down to one that stays. */
function nextLeaving(previous: readonly TranscriptRowModel[], rows: readonly TranscriptRowModel[], leaving: Leaving) {
  const keys = new Set<unknown>(rows.map((row) => row.key));
  const goneKey = (key: Key) => !keys.has(key);
  const next = new Map([...leaving].filter(([key]) => !keys.has(key)));
  for (const [at, row] of previous.entries()) {
    if (keys.has(row.key) || !leavesEased(previous, at, rows, goneKey)) continue;
    const under: Key[] = [];
    for (let above = at - 1; above >= 0; above -= 1) {
      const key = previous[above]?.key as Key;
      under.push(key);
      if (keys.has(key)) break;
    }
    next.set(row.key, { row, under });
  }
  return next;
}

/** The rows to draw: `rows`, with each row that leaves eased (`leavesEased`) kept where it stood until its seat
 *  has eased shut (`leave` then lets it go). `leaving`: their keys, which the rows around them no longer stand against.
 *  Another session's rows keep none. */
export function useLeavingRows(rows: readonly TranscriptRowModel[], sessionKey: string) {
  const [state, setState] = useState<{ rows: readonly TranscriptRowModel[]; sessionKey: string; leaving: Leaving }>(
    () => ({ rows, sessionKey, leaving: new Map() })
  );
  let current = state;
  if (state.rows !== rows || state.sessionKey !== sessionKey) {
    // Taken in as the rows change, during the render that brings them.
    current = {
      rows,
      sessionKey,
      leaving: state.sessionKey === sessionKey ? nextLeaving(state.rows, rows, state.leaving) : new Map(),
    };
    setState(current);
  }
  const { leaving } = current;
  const drawn = useMemo(() => {
    if (leaving.size === 0) return { rows, leaving: NONE };
    const out = [...rows];
    for (const [, { row, under }] of leaving) {
      if (under.length === 0) {
        out.unshift(row);
        continue;
      }
      // One with no row it stood under left drawn is not drawn: the list lets it go (it is in `leaving`, unmounted).
      const at = under.map((above) => out.findIndex((other) => other.key === above)).find((index) => index >= 0);
      if (at !== undefined) out.splice(at + 1, 0, row);
    }
    return { rows: out as readonly TranscriptRowModel[], leaving: new Set(leaving.keys()) as ReadonlySet<unknown> };
  }, [rows, leaving]);
  const leave = useCallback((key: unknown) => {
    setState((previous) => {
      if (!previous.leaving.has(key)) return previous;
      const next = new Map(previous.leaving);
      next.delete(key);
      return { ...previous, leaving: next };
    });
  }, []);
  return { ...drawn, leave };
}
