import { createContext, useContext } from 'react';
import type { Snapshot, TranscriptItem } from './desktop-types';
import { CarriedFacts, carriedFold } from './list-carry';

/** What an open loop waits on as its footer names it: shell jobs and agents (at work or waiting to start). */
export type LoopWaiting = { shell: number; agent: number };
/** A turn end's place in its turn loop (the core's turn_loop.rs): whether a later turn of the loop follows it, when the loop
 *  settled once its closing row is held, and what the open loop waits on (`null`: nothing, it is closed or a turn follows;
 *  absent: an end with no loop facts). Each turn shows its own time: the loop only dates a reply and names the work it waits on. */
export type TurnLoopEnd = {
  continues: boolean;
  settledAt?: number;
  waiting?: LoopWaiting | null;
};
/** The transcript's turn ends by id. `live`: the ends that what runs now changes, read before `ends` (`turnLoopEndOf`). */
export type TurnLoop = { ends: ReadonlyMap<string, TurnLoopEnd>; live?: ReadonlyMap<string, TurnLoopEnd> };
/** What the core publishes of the session's loops now: the loop a running (or just submitted) turn is of, and the open loop
 *  (the runtime section's `turnLoop`), absent while none is open. */
export type LiveLoop = {
  runningStartedAt: number;
  open: { startedAt: number; agents: number; shells: number } | null;
};

const NO_TURN_LOOP: TurnLoop = { ends: new Map() };
export const NO_LIVE_LOOP: LiveLoop = { runningStartedAt: 0, open: null };
export const TurnLoopContext = createContext<TurnLoop>(NO_TURN_LOOP);

const positive = (value: unknown): number =>
  typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0;

/** `running`: a turn runs now, or was just submitted. A turn admitted while a loop is open joins it (turn_loop.rs). */
export function liveLoopOf(snapshot: Pick<Snapshot, 'spinner' | 'turnLoop'>, running: boolean): LiveLoop {
  const shown = snapshot.turnLoop;
  const open = positive(shown?.startedAt)
    ? {
        startedAt: positive(shown?.startedAt),
        agents: positive(shown?.running) + positive(shown?.queued),
        shells: positive(shown?.shells),
      }
    : null;
  const runningStartedAt = running ? positive(snapshot.spinner?.loopStartedAt) || open?.startedAt || 0 : 0;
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

type LoopEnd = { at: number; id: string; startedAt: number };
type RecordedLoops = {
  /** The transcript's ends as recorded, with nothing running and no loop open. */
  ends: ReadonlyMap<string, TurnLoopEnd>;
  /** Each loop's last end, by its id: none for an end without one, or one whose id a later end takes. */
  lastEnds: ReadonlyMap<number, string>;
};

/** The recorded loops of a list of items: read on from the items a frame left in place, and the same object while no end or
 *  closing row came or went. */
const recordedLoopsOf = carriedFold<
  TranscriptItem,
  { settled: CarriedFacts<number, number>; ends: LoopEnd[]; changed: boolean },
  RecordedLoops
>({
  make: () => ({ settled: new CarriedFacts(), ends: [], changed: false }),
  rewind(state, from) {
    state.settled.rewind(from, () => {
      state.changed = true;
    });
    while ((state.ends.at(-1)?.at ?? -1) >= from) {
      state.ends.pop();
      state.changed = true;
    }
  },
  read(state, items, from) {
    for (let at = from; at < items.length; at += 1) {
      const item = items[at] as TranscriptItem;
      const startedAt = positive(item.loopStartedAt);
      if (!startedAt || (item.kind !== 'turndone' && item.kind !== 'loopdone')) continue;
      const settledAt = positive(item.loopSettledAt);
      if (settledAt) state.settled.set(at, startedAt, settledAt);
      if (item.kind === 'turndone') state.ends.push({ at, id: item.id ? String(item.id) : '', startedAt });
      state.changed = true;
    }
  },
  result(state, _items, held) {
    if (held && !state.changed) return held;
    state.changed = false;
    const last = new Map<number, LoopEnd>();
    const named = new Map<string, LoopEnd>();
    for (const end of state.ends) {
      last.set(end.startedAt, end);
      if (end.id) named.set(end.id, end);
    }
    const ends = new Map<string, TurnLoopEnd>();
    const lastEnds = new Map<number, string>();
    for (const [id, end] of named) {
      const settledAt = state.settled.get(end.startedAt);
      const continues = last.get(end.startedAt) !== end;
      ends.set(id, { continues, ...(settledAt === undefined ? {} : { settledAt }), waiting: null });
      if (!continues) lastEnds.set(end.startedAt, id);
    }
    // An end read again that says the same leaves the loops as they were.
    const same =
      held !== undefined &&
      sameTurnLoop(held, { ends }) &&
      held.lastEnds.size === lastEnds.size &&
      [...lastEnds].every(([startedAt, id]) => held.lastEnds.get(startedAt) === id);
    return same ? held : { ends, lastEnds };
  },
});

/** Every fact is one the core wrote: an end's own loop start, a later end or closing row of the same loop, and the live loop.
 *  An end stored before loops were recorded has none. The live loop changes only the last end of its own loop: an earlier one
 *  is followed whatever runs. */
export function turnLoopOf(items: readonly TranscriptItem[], live: LiveLoop): TurnLoop {
  const { ends, lastEnds } = recordedLoopsOf(items);
  if (!ends.size) return NO_TURN_LOOP;
  const now = new Map<string, TurnLoopEnd>();
  for (const startedAt of new Set([live.runningStartedAt, live.open?.startedAt ?? 0])) {
    const id = lastEnds.get(startedAt);
    const recorded = id === undefined ? undefined : ends.get(id);
    if (id === undefined || !recorded) continue;
    const open = live.open?.startedAt === startedAt && recorded.settledAt === undefined ? live.open : null;
    // An open loop that waits on no agent or shell job waits on a report or continuation owed: a turn of it follows.
    const continues = live.runningStartedAt === startedAt || Boolean(open && open.agents + open.shells === 0);
    const waiting = open && !continues ? { shell: open.shells, agent: open.agents } : null;
    if (continues || waiting) now.set(id, { ...recorded, continues, waiting });
  }
  return now.size ? { ends, live: now } : { ends };
}

/** `loop`, where each end in `silent`, whose turn left no row, has what it waits on named at the end shown before it. */
export function waitingAtShownEnds(loop: TurnLoop, silent: ReadonlyMap<string, TranscriptItem>): TurnLoop {
  let live: Map<string, TurnLoopEnd> | undefined;
  for (const [id, shown] of silent) {
    const waiting = endIn(loop, id)?.waiting;
    if (!waiting) continue;
    live ??= new Map(loop.live);
    const at = String(shown.id);
    live.set(at, { ...(endIn(loop, at) ?? { continues: true }), waiting });
  }
  return live ? { ...loop, live } : loop;
}

/** The loops of a stretch of history shown above the live rows: the live rows' own where both hold an end. */
export function joinedTurnLoop(shown: TurnLoop, live: TurnLoop): TurnLoop {
  const over = new Map([...(shown.live ?? [])].filter(([id]) => !live.ends.has(id)));
  for (const [id, end] of live.live ?? []) over.set(id, end);
  const ends = joinedEnds(shown.ends, live.ends);
  return over.size ? { ends, live: over } : { ends };
}

const joined = new WeakMap<TurnLoop['ends'], { live: TurnLoop['ends']; ends: TurnLoop['ends'] }>();
function joinedEnds(shown: TurnLoop['ends'], live: TurnLoop['ends']): TurnLoop['ends'] {
  const held = joined.get(shown);
  if (held?.live === live) return held.ends;
  const ends = new Map([...shown, ...live]);
  joined.set(shown, { live, ends });
  return ends;
}

function sameEnd(a: TurnLoopEnd | undefined, b: TurnLoopEnd | undefined): boolean {
  return (
    a === b ||
    (a !== undefined &&
      b !== undefined &&
      a.continues === b.continues &&
      a.settledAt === b.settledAt &&
      a.waiting?.agent === b.waiting?.agent &&
      a.waiting?.shell === b.waiting?.shell)
  );
}

const endIn = (loop: TurnLoop, id: string): TurnLoopEnd | undefined => loop.live?.get(id) ?? loop.ends.get(id);

export function sameTurnLoop(a: TurnLoop, b: TurnLoop): boolean {
  const same = (id: string) => sameEnd(endIn(a, id), endIn(b, id));
  if (a.ends === b.ends) return [...(a.live?.keys() ?? []), ...(b.live?.keys() ?? [])].every(same);
  if (a.ends.size !== b.ends.size) return false;
  for (const id of a.ends.keys()) if (!same(id)) return false;
  return true;
}

const settledKeys = new WeakMap<TurnLoop['ends'], string>();

/** The loop settlements replies are dated by (`replyEndedAt`), as one key: it changes as one comes or goes, not as a loop's
 *  waiting counts do. */
export function loopSettlementsKey(loop: TurnLoop): string {
  let key = settledKeys.get(loop.ends);
  if (key === undefined) {
    key = [...loop.ends]
      .flatMap(([id, end]) => (end.settledAt && !end.continues ? [`${id}:${end.settledAt}`] : []))
      .join('\0');
    settledKeys.set(loop.ends, key);
  }
  for (const [id, end] of loop.live ?? []) {
    if (end.continues && end.settledAt && !loop.ends.get(id)?.continues) key += `\0-${id}`;
  }
  return key;
}

/** The loop facts of the turn end `item`; undefined for any other item or an end with none. */
export function turnLoopEndOf(loop: TurnLoop, item: TranscriptItem | undefined): TurnLoopEnd | undefined {
  if (item?.kind !== 'turndone' || !item.id) return undefined;
  return endIn(loop, String(item.id));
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
  return (loop && !loop.continues ? positive(loop.settledAt) : 0) || positive(completion?.at) || positive(item.at);
}

/** What the footer of an end waits on: the core's open loop for an end with loop facts, else the counts the caller read from
 *  the session's work (an end stored before loops were recorded); undefined when nothing. */
export function loopWaitingOf(loop: TurnLoopEnd | undefined, fallback?: LoopWaiting): LoopWaiting | undefined {
  const counts = loop && loop.waiting !== undefined ? loop.waiting : fallback;
  return counts && counts.shell + counts.agent > 0 ? counts : undefined;
}
