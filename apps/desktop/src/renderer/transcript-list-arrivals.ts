import { useLayoutEffect, useMemo, useRef } from 'react';
import type { TranscriptFlowModel } from './transcript-flow-virtualizer';
import type { TranscriptRowModel } from './transcript-rows';

const NO_ARRIVALS: ReadonlySet<unknown> = new Set();

/** The keys of `rows` that `committed` did not have, drawn after the first of its rows that `rows` keeps: rows arriving
 *  live (history drawn in comes before it). None when the transcript shows another session, showed nothing, or keeps
 *  none of what it showed. */
function liveArrivals(
  committed: { rows: readonly TranscriptRowModel[]; sessionKey: string },
  rows: readonly TranscriptRowModel[],
  sessionKey: string,
  indexOfKey: (key: unknown) => number
): ReadonlySet<unknown> {
  if (committed.sessionKey !== sessionKey || committed.rows === rows) return NO_ARRIVALS;
  let first = -1;
  for (const row of committed.rows) {
    first = indexOfKey(row.key);
    if (first >= 0) break;
  }
  if (first < 0) return NO_ARRIVALS;
  const known = new Set(committed.rows.map((row) => row.key));
  const arrived = new Set<unknown>();
  for (let at = first + 1; at < rows.length; at += 1) {
    const key = rows[at]?.key;
    if (!known.has(key)) arrived.add(key);
  }
  return arrived.size > 0 ? arrived : NO_ARRIVALS;
}

/** Rows that arrive live: drawn after the last row this transcript already showed, in the commit they come in. A card
 *  in one eases in (transcript-height-motion.tsx); rows drawn from history, mounted again by the window, or shown
 *  when the transcript opens do not. */
export function useLiveArrivals(
  model: TranscriptFlowModel,
  rows: readonly TranscriptRowModel[],
  sessionKey: string,
  history: boolean
) {
  const committedRowsRef = useRef({ rows, sessionKey, history });
  const arrivals = useMemo(
    () =>
      history || committedRowsRef.current.history
        ? NO_ARRIVALS
        : liveArrivals(committedRowsRef.current, rows, sessionKey, (key) => model.indexOfKey(key)),
    [model, rows, sessionKey, history]
  );
  const arrivalsRef = useRef(arrivals);
  arrivalsRef.current = committedRowsRef.current.rows === rows ? NO_ARRIVALS : arrivals;
  useLayoutEffect(() => {
    committedRowsRef.current = { rows, sessionKey, history };
    arrivalsRef.current = NO_ARRIVALS;
  });
  return arrivalsRef;
}
