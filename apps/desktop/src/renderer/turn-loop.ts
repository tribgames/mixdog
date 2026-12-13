import { createContext, useContext } from 'react';
import type { Snapshot, TranscriptItem } from './desktop-types';

/** What an open loop waits on as its footer names it: shell jobs and agents (at work or waiting to start). */
export type LoopWaiting = { shell: number; agent: number };
/** A turn end's place in its turn loop (the core's turn_loop.rs): when the loop's first turn started, whether a later
 *  turn of the loop follows it, whether an earlier one came before, when the loop settled once its closing row is held,
 *  and what the open loop waits on (`null`: nothing, it is closed or a turn follows; absent: an end with no loop facts). */
export type TurnLoopEnd = {
  startedAt: number;
  continues: boolean;
  spans: boolean;
  settledAt?: number;
  waiting?: LoopWaiting | null;
};
/** The transcript's turn ends by id, and the loop start the running turn continues (0: none known). */
export type TurnLoop = { ends: ReadonlyMap<string, TurnLoopEnd>; liveStartedAt: number };
/** What the core publishes of the session's loops now: the loop a running (or just submitted) turn is of, and the open loop
 *  (the runtime section's `turnLoop`), absent while none is open. */
export type LiveLoop = {
  runningStartedAt: number;
  open: { startedAt: number; agents: number; shells: number } | null;
};

const NO_TURN_LOOP: TurnLoop = { ends: new Map(), liveStartedAt: 0 };
export const NO_LIVE_LOOP: LiveLoop = { runningStartedAt: 0, open: null };
export const TurnLoopContext = createContext<TurnLoop>(NO_TURN_LOOP);

const stamp = (value: unknown): number =>
  typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0;
const count = (value: unknown): number =>
  typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0;

/** `running`: a turn runs now, or was just submitted. A turn admitted while a loop is open joins it (turn_loop.rs). */
export function liveLoopOf(snapshot: Pick<Snapshot, 'spinner' | 'turnLoop'>, running: boolean): LiveLoop {
  const shown = snapshot.turnLoop;
  const open = stamp(shown?.startedAt)
    ? {
        startedAt: stamp(shown?.startedAt),
        agents: count(shown?.running) + count(shown?.queued),
        shells: count(shown?.shells),
      }
    : null;
  const runningStartedAt = running ? stamp(snapshot.spinner?.loopStartedAt) || open?.startedAt || 0 : 0;
  if (!runningStartedAt && !open) return NO_LIVE_LOOP;
  return { runningStartedAt, open };
}

export function sameLiveLoop(a: LiveLoop, b: LiveLoop): boolean {
  return (
    a.runningStartedAt === b.runningStartedAt &&
    a.open?.startedAt === b.open?.startedAt &&
    a.open?.agents === b.open?.agents &&
    a.open?.shells === b.open?.shells
  );
}

/** Every fact is one the core wrote: an end's own loop start, elapsed time and end, a later end or closing row of the same
 *  loop, and the live loop. An end stored before loops were recorded has none. */
export function turnLoopOf(items: readonly TranscriptItem[], live: LiveLoop): TurnLoop {
  const settled = new Map<number, number>();
  const ends: TranscriptItem[] = [];
  for (const item of items) {
    const startedAt = stamp(item.loopStartedAt);
    if (!startedAt) continue;
    if (item.kind === 'turndone') ends.push(item);
    const settledAt = stamp(item.loopSettledAt);
    if (settledAt && (item.kind === 'turndone' || item.kind === 'loopdone')) settled.set(startedAt, settledAt);
  }
  const liveStartedAt = live.runningStartedAt;
  if (!ends.length) return liveStartedAt ? { ends: new Map(), liveStartedAt } : NO_TURN_LOOP;
  const byId = new Map<string, TurnLoopEnd>();
  ends.forEach((end, index) => {
    if (!end.id) return;
    const startedAt = stamp(end.loopStartedAt);
    const settledAt = settled.get(startedAt);
    const open = live.open?.startedAt === startedAt && settledAt === undefined ? live.open : null;
    const followed = ends.slice(index + 1).some((later) => stamp(later.loopStartedAt) === startedAt);
    // An open loop that waits on no agent or shell job waits on a report or continuation owed: a turn of it follows.
    const continues = followed || liveStartedAt === startedAt || Boolean(open && open.agents + open.shells === 0);
    // The end's own turn started at its end less its elapsed time; a loop started earlier had a turn before it.
    const turnStartedAt = stamp(end.at) - Math.max(0, Number(end.elapsedMs) || 0);
    byId.set(String(end.id), {
      startedAt,
      continues,
      spans: stamp(end.at) > 0 && startedAt < turnStartedAt,
      ...(settledAt === undefined ? {} : { settledAt }),
      waiting: open && !continues ? { shell: open.shells, agent: open.agents } : null,
    });
  });
  return { ends: byId, liveStartedAt };
}

export function sameTurnLoop(a: TurnLoop, b: TurnLoop): boolean {
  if (a.liveStartedAt !== b.liveStartedAt || a.ends.size !== b.ends.size) return false;
  for (const [id, end] of a.ends) {
    const other = b.ends.get(id);
    if (
      !other ||
      other.startedAt !== end.startedAt ||
      other.continues !== end.continues ||
      other.spans !== end.spans ||
      other.settledAt !== end.settledAt ||
      other.waiting?.agent !== end.waiting?.agent ||
      other.waiting?.shell !== end.waiting?.shell
    )
      return false;
  }
  return true;
}

/** The loop facts of the turn end `item`; undefined for any other item or an end with none. */
export function turnLoopEndOf(loop: TurnLoop, item: TranscriptItem | undefined): TurnLoopEnd | undefined {
  return item?.kind === 'turndone' && item.id ? loop.ends.get(String(item.id)) : undefined;
}

export function useTurnLoopEnd(item: TranscriptItem): TurnLoopEnd | undefined {
  return turnLoopEndOf(useContext(TurnLoopContext), item);
}

/** When a reply ended, as its footer's time and the day it is filed under both read it: the loop's settlement on the
 *  loop's last end (an end a later turn follows keeps its own), else when its turn ended, else when it was written. */
export function replyEndedAt(
  item: TranscriptItem,
  completion: TranscriptItem | undefined,
  loop: TurnLoopEnd | undefined
): number {
  return (loop && !loop.continues ? stamp(loop.settledAt) : 0) || stamp(completion?.at) || stamp(item.at);
}

export function useLiveLoopStart(): number {
  return useContext(TurnLoopContext).liveStartedAt;
}

/** What the footer of an end waits on: the core's open loop for an end with loop facts, else the counts the caller read from
 *  the session's work (an end stored before loops were recorded); undefined when nothing. */
export function loopWaitingOf(loop: TurnLoopEnd | undefined, fallback?: LoopWaiting): LoopWaiting | undefined {
  const counts = loop && loop.waiting !== undefined ? loop.waiting : fallback;
  return counts && counts.shell + counts.agent > 0 ? counts : undefined;
}
