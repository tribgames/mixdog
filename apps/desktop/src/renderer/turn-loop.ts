import { createContext, useContext } from 'react';
import type { TranscriptItem } from './desktop-types';

/** A turn end's place in its turn loop (the core's turn_loop.rs): when the loop's first turn started, whether a later
 *  turn of the loop follows it, whether an earlier one came before. */
export type TurnLoopEnd = { startedAt: number; continues: boolean; spans: boolean };
/** The transcript's turn ends by id, and the loop start the running turn continues (0: a loop of its own). */
export type TurnLoop = { ends: ReadonlyMap<string, TurnLoopEnd>; liveStartedAt: number };

const NO_TURN_LOOP: TurnLoop = { ends: new Map(), liveStartedAt: 0 };
export const TurnLoopContext = createContext<TurnLoop>(NO_TURN_LOOP);

/** An end stored before loops were recorded has none. */
function loopStart(item: TranscriptItem | undefined): number {
  const value = item?.loopStartedAt;
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0;
}

/** `running`: a turn runs now. It is of the last end's loop when background work remained at that end: the core starts
 *  a report's turn and a message sent while the work runs in the open loop. */
export function turnLoopOf(items: readonly TranscriptItem[], running: boolean): TurnLoop {
  const ends = items.filter((item) => item.kind === 'turndone');
  if (!ends.some((end) => loopStart(end) > 0)) return NO_TURN_LOOP;
  const last = ends.at(-1);
  const liveStartedAt = running && last?.backgroundRemaining === true ? loopStart(last) : 0;
  const byId = new Map<string, TurnLoopEnd>();
  ends.forEach((end, index) => {
    const startedAt = loopStart(end);
    if (!startedAt || !end.id) return;
    const next = ends[index + 1];
    byId.set(String(end.id), {
      startedAt,
      continues: next ? loopStart(next) === startedAt : liveStartedAt === startedAt,
      spans: index > 0 && loopStart(ends[index - 1]) === startedAt,
    });
  });
  return { ends: byId, liveStartedAt };
}

export function sameTurnLoop(a: TurnLoop, b: TurnLoop): boolean {
  if (a.liveStartedAt !== b.liveStartedAt || a.ends.size !== b.ends.size) return false;
  for (const [id, end] of a.ends) {
    const other = b.ends.get(id);
    if (!other || other.startedAt !== end.startedAt || other.continues !== end.continues || other.spans !== end.spans)
      return false;
  }
  return true;
}

export function useTurnLoopEnd(item: TranscriptItem): TurnLoopEnd | undefined {
  const loop = useContext(TurnLoopContext);
  return item.kind === 'turndone' && item.id ? loop.ends.get(String(item.id)) : undefined;
}

export function useLiveLoopStart(): number {
  return useContext(TurnLoopContext).liveStartedAt;
}
