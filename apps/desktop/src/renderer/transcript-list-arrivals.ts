import { useLayoutEffect, useMemo, useRef } from 'react';
import { carriedFirsts, keptFrom } from './list-carry';
import type { TranscriptFlowModel } from './transcript-flow-virtualizer';
import { isThreadDivider } from './transcript-primitives';
import type { TranscriptRowModel } from './transcript-rows';
import { keysBehind } from './turn-fold';

const NO_ARRIVALS: ReadonlySet<unknown> = new Set();

/** Each key's first place among the rows drawn. Its own reading: the ones made of the rows listed (rows leaving aside) are
 *  carried on from another list. */
const drawnPlaces = carriedFirsts((row: TranscriptRowModel) => row.key);

type TurnWorkRow = Extract<TranscriptRowModel, { _tag: 'TurnWork' }>;

/** Whether the line `row` comes over work that began under words which stay: where it takes the place of words, it stands
 *  there at once. */
const comesAlone = (
  row: TurnWorkRow,
  places: ReadonlyMap<TranscriptRowModel['key'], number>,
  changed: ReadonlySet<unknown>
): boolean =>
  !row.rows.some((own) => own._tag === 'AssistantPart' && changed.has(own.key) && places.get(own.key) === undefined);

/** Whether the line `row` of work that is over comes with that work: `had` what was drawn, or stood behind a line. */
const comesWithWork = (row: TurnWorkRow, had: (key: TranscriptRowModel['key']) => boolean): boolean =>
  !row.rows.some((own) => own._tag === 'ToolActivity' && had(own.key));

/** The keys eligible to ease in that `committed` did not have, drawn after the first of its rows that `rows` keeps: rows arriving
 *  live (history drawn in comes before it). None when the transcript shows another session, showed nothing, or keeps
 *  none of what it showed. The rows both lists begin with are known, and are not read. */
function liveArrivals(
  committed: { rows: readonly TranscriptRowModel[]; sessionKey: string },
  rows: readonly TranscriptRowModel[],
  sessionKey: string,
  indexOfKey: (key: unknown) => number
): ReadonlySet<unknown> {
  // Read of every list drawn, so the next is read on from it.
  const places = drawnPlaces(rows);
  if (committed.sessionKey !== sessionKey || committed.rows === rows) return NO_ARRIVALS;
  let first = -1;
  for (const row of committed.rows) {
    first = indexOfKey(row.key);
    if (first >= 0) break;
  }
  if (first < 0) return NO_ARRIVALS;
  const kept = keptFrom(rows, committed.rows);
  const changed = new Set<unknown>();
  const behind = new Set<unknown>();
  for (let at = kept; at < committed.rows.length; at += 1) {
    const row = committed.rows[at];
    changed.add(row?.key);
    if (row?._tag === 'TurnWork') for (const own of row.rows) behind.add(own.key);
    // What stood behind a line was there, and is no arrival where the lines went with the choice of how much shows.
    if (row?._tag === 'TurnWork' && indexOfKey(row.key) < 0) for (const key of keysBehind(row)) changed.add(key);
  }
  const known = {
    has: (key: TranscriptRowModel['key']) => changed.has(key) || (places.get(key) ?? rows.length) < kept,
  };
  const arrived = new Set<unknown>();
  for (let at = Math.max(first + 1, kept); at < rows.length; at += 1) {
    const row = rows[at];
    if (known.has(row.key)) continue;
    if (row._tag === 'TurnWork') {
      const comes = row.line
        ? comesAlone(row, places, changed)
        : comesWithWork(row, (key) => behind.has(key) || known.has(key));
      if (!comes) continue;
    }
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
  const above = rows.at(-2);
  // A reply that arrives whole takes the band's room itself, and the rest of it opens under the reply.
  const whole =
    rows.at(-1)?._tag === 'BandRest' &&
    previous?._tag === 'Thinking' &&
    above?._tag === 'AssistantPart' &&
    arrivalsRef.current.has(above.key);
  const taker = whole ? above : rows.at(-1);
  const taken =
    taker !== undefined &&
    arrivalsRef.current.has(taker.key) &&
    (previous?._tag === 'Thinking' || previous?._tag === 'BandRest');
  /** The row that takes over the room of the band, or of the rest of it, the list ended in (`from`). */
  return { arrivalsRef, bandTaker: taken ? { key: taker.key, from: previous.key } : undefined };
}
