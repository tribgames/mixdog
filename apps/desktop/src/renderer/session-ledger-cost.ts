import { useCallback, useEffect, useSyncExternalStore } from 'react';
import { costReadoutItem, type ReadoutItem } from './composer-usage-readout';
import type { Snapshot } from './desktop-types';
import { registerIdleReclaim } from './idle-reclaim';
import { MIN_READ_GAP_MS } from './island-session-usage';
import { record } from './record-utils';
import { useSurfaceActive } from './surface-activity';
import { usageMoney } from './usage-format';
import { plainFloorNote, statsNumber, unpricedTurns, usageFloor } from './usage-stats-model';

/** What the usage ledger prices a session at; `floor`: part of its requests has no known price or usage. */
export interface SessionCost {
  usd: number;
  floor: boolean;
}

interface Held {
  cost: SessionCost | null;
  /** The cue the readers gave last, and how often it moved; `answered`: the move the last read answered. */
  cue: string;
  moves: number;
  answered: number;
  startedAt: number;
  reading: boolean;
  timer: ReturnType<typeof setTimeout> | null;
  readers: Set<() => void>;
}

const HELD_SESSIONS = 16;
const held = new Map<string, Held>();

function dropUnread(keep: number): void {
  for (const [sessionId, entry] of held) {
    if (held.size <= keep) return;
    if (entry.readers.size === 0 && !entry.reading && !entry.timer) held.delete(sessionId);
  }
}

registerIdleReclaim(() => dropUnread(0));

function heldFor(sessionId: string): Held {
  let entry = held.get(sessionId);
  if (!entry) {
    entry = {
      cost: null,
      cue: '',
      moves: 0,
      answered: 0,
      startedAt: Number.NEGATIVE_INFINITY,
      reading: false,
      timer: null,
      readers: new Set(),
    };
    held.set(sessionId, entry);
    dropUnread(HELD_SESSIONS);
  }
  return entry;
}

export const atWork = (snapshot: Snapshot): boolean => Boolean(snapshot.busy || snapshot.commandBusy);

/** The cost in one getSessionUsage answer; null when nothing of it is priced. */
export function sessionCostOf(value: unknown): SessionCost | null {
  const usage = record(value);
  const usd = statsNumber(usage.costUsd);
  const unpriced = unpricedTurns(usage);
  if (usd <= 0 || (unpriced > 0 && unpriced >= statsNumber(usage.turns))) return null;
  return { usd, floor: unpriced > 0 || usageFloor(usage) };
}

/** Every reader of a session shares its reads, which start at least MIN_READ_GAP_MS apart. */
function read(sessionId: string, entry: Held): void {
  if (entry.reading || entry.timer || entry.answered === entry.moves) return;
  const invoke = window.mixdogDesktop?.invokeCapability;
  if (typeof invoke !== 'function') return;
  const wait = entry.startedAt + MIN_READ_GAP_MS - Date.now();
  if (wait > 0) {
    entry.timer = setTimeout(() => {
      entry.timer = null;
      if (entry.readers.size > 0) read(sessionId, entry);
    }, wait);
    return;
  }
  entry.startedAt = Date.now();
  entry.reading = true;
  const asked = entry.moves;
  Promise.resolve(invoke({ capability: 'getSessionUsage', args: [], sessionId }))
    .then(
      (result) => {
        entry.answered = asked;
        const cost = sessionCostOf(result?.value);
        if (cost?.usd === entry.cost?.usd && cost?.floor === entry.cost?.floor) return;
        entry.cost = cost;
        for (const changed of entry.readers) changed();
      },
      // The last answer stands until a request of the session, or a new reader, asks again.
      () => undefined
    )
    .finally(() => {
      entry.reading = false;
      if (entry.readers.size > 0 && entry.moves !== asked) read(sessionId, entry);
    });
}

/** The session's cost from the usage ledger, read again while `live` when a request of the session moved its totals, or a
 *  turn or a command began or ended (an aborted turn and a compaction are billed and move no total), and when a reader
 *  becomes active. */
export function useSessionCost(sessionId: string, snapshot: Snapshot, live = true): SessionCost | null {
  const active = useSurfaceActive() && live;
  const cue = JSON.stringify([record(snapshot.stats).usageReadout ?? null, atWork(snapshot)]);
  const subscribe = useCallback(
    (changed: () => void) => {
      const readers = sessionId ? heldFor(sessionId).readers : null;
      readers?.add(changed);
      return () => {
        readers?.delete(changed);
      };
    },
    [sessionId]
  );
  const cost = useSyncExternalStore(
    subscribe,
    () => (sessionId && held.get(sessionId)?.cost) || null,
    () => null
  );
  // Before the cue's effect, which reads: no reader heard what ran while none was active, so the held figure is not current.
  useEffect(() => {
    if (!sessionId || !active) return;
    const entry = heldFor(sessionId);
    if (entry.answered === entry.moves) entry.moves += 1;
  }, [sessionId, active]);
  useEffect(() => {
    if (!sessionId || !active) return;
    const entry = heldFor(sessionId);
    if (entry.cue !== cue) {
      entry.cue = cue;
      entry.moves += 1;
    }
    read(sessionId, entry);
  }, [sessionId, active, cue]);
  return cost;
}

/** The cost as the readouts draw it; that it is a floor is its tooltip's to say. */
export function sessionCostItem(cost: SessionCost | null): ReadoutItem | null {
  if (!cost) return null;
  const item = costReadoutItem(usageMoney(cost.usd));
  return cost.floor ? { ...item, label: `${item.label}\n${plainFloorNote()}` } : item;
}
