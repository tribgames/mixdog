import { useLayoutEffect, useMemo, useRef } from 'react';
import type { TranscriptFlowModel } from './transcript-flow-virtualizer';
import { isThreadDivider } from './transcript-primitives';
import type { TranscriptRowModel } from './transcript-rows';

const NO_ARRIVALS: ReadonlySet<unknown> = new Set();

/** The keys eligible to ease in that `committed` did not have, drawn after the first of its rows that `rows` keeps: rows arriving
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
    const row = rows[at];
    if (known.has(row.key)) continue;
    if (row._tag === 'TurnGap') {
      const next = rows[at + 1];
      // A queued prompt arriving eases in with the gap it stands under; a sent prompt's gap takes its room at once, with
      // the room the composer clearing gives back.
      const prompt = next?._tag === 'UserMessage' && Boolean(next.item.steer) && !known.has(next.key);
      if (!prompt && (next?._tag !== 'AssistantPart' || !isThreadDivider(next.item))) continue;
      // A divider replacing the working line inherits its gap as well as its height.
      if (
        !prompt &&
        at === rows.length - 2 &&
        committed.rows.at(-1)?._tag === 'Thinking' &&
        committed.rows.at(-2)?._tag === 'TurnGap'
      )
        continue;
    }
    arrived.add(row.key);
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
  const previous = committedRowsRef.current.rows.at(-1);
  const last = rows.at(-1);
  const replacedBand =
    previous?._tag === 'Thinking' && last && last._tag !== 'Thinking' && arrivalsRef.current.has(last.key)
      ? previous.key
      : undefined;
  return { arrivalsRef, replacedBand };
}
