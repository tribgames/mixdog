import { useSyncExternalStore } from 'react';
import type { DesktopSessionSummary } from '../shared/contract';
import { sessionDisplayTitle } from './session-display-title';

export interface SessionGlance {
  title: string;
  preview: string;
  working: boolean;
}

let glances: ReadonlyMap<string, SessionGlance> = new Map();
const listeners = new Set<() => void>();
let compactEpochs: ReadonlyMap<string, number> = new Map();
const compactEpochListeners = new Set<() => void>();
const compactEpochAdvanceListeners = new Set<(sessionId: string, epoch: number) => void>();

type SessionGlanceInput = Pick<DesktopSessionSummary, 'id' | 'title' | 'preview' | 'working'> & {
  compactCount?: number;
};

function explicitCompactEpoch(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null;
}

function applySessionGlances(sessions: readonly SessionGlanceInput[], liveCatalog: boolean): void {
  const next = new Map<string, SessionGlance>();
  let changed = false;
  const nextEpochs = new Map<string, number>();
  let epochsChanged = false;
  const advanced: Array<[string, number]> = [];
  for (const session of sessions) {
    const title = session.title || '';
    const preview = session.preview || '';
    const working = session.working === true;
    const previous = glances.get(session.id);
    if (previous && previous.title === title && previous.preview === preview && previous.working === working) {
      next.set(session.id, previous);
    } else {
      next.set(session.id, { title, preview, working });
      changed = true;
    }
    const explicit = explicitCompactEpoch(session.compactCount);
    // Durable localStorage seed omits compactCount, so only live catalogs or explicit counts record an epoch.
    const epoch = explicit ?? (liveCatalog ? 0 : null);
    if (epoch !== null) {
      nextEpochs.set(session.id, epoch);
      const previousEpoch = compactEpochs.get(session.id);
      if (previousEpoch !== epoch) {
        epochsChanged = true;
        if ((previousEpoch !== undefined && epoch > previousEpoch) || (previousEpoch === undefined && epoch > 0)) {
          advanced.push([session.id, epoch]);
        }
      }
    }
  }
  if (changed || next.size !== glances.size) {
    glances = next;
    for (const listener of [...listeners]) listener();
  }
  if (epochsChanged || nextEpochs.size !== compactEpochs.size) {
    compactEpochs = nextEpochs;
    for (const [sessionId, epoch] of advanced) {
      for (const notify of [...compactEpochAdvanceListeners]) notify(sessionId, epoch);
    }
    for (const listener of [...compactEpochListeners]) listener();
  }
}

/** Take the titles and run states of a fresh catalog; listeners hear only real changes. */
export function publishSessionGlances(sessions: readonly SessionGlanceInput[]): void {
  applySessionGlances(sessions, true);
}

/** The durable cache's glances for the first paint, taken only while nothing
 *  reads the store (seedAgentRooms in agent-room-store.ts says why). */
export function seedSessionGlances(sessions: readonly SessionGlanceInput[]): void {
  if (listeners.size === 0 && compactEpochListeners.size === 0) applySessionGlances(sessions, false);
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

function subscribeCompactEpochs(listener: () => void): () => void {
  compactEpochListeners.add(listener);
  return () => compactEpochListeners.delete(listener);
}

/** Latest catalog compaction count for `sessionId`, or null when absent from the catalog. */
export function sessionCompactEpoch(sessionId: string): number | null {
  if (!sessionId) return null;
  return compactEpochs.get(sessionId) ?? null;
}

/** Notified synchronously when a session's catalog compaction count advances. */
export function onSessionCompactEpochAdvance(listener: (sessionId: string, epoch: number) => void): () => void {
  compactEpochAdvanceListeners.add(listener);
  return () => compactEpochAdvanceListeners.delete(listener);
}

/** Reactive compaction epoch for `sessionId`; null when absent from the catalog. */
export function useSessionCompactEpoch(sessionId: string): number | null {
  const read = () => (sessionId ? (compactEpochs.get(sessionId) ?? null) : null);
  return useSyncExternalStore(subscribeCompactEpochs, read, read);
}

/** `sessionId`'s title and run state; null when the catalog does not hold it. */
export function useSessionGlance(sessionId: string): SessionGlance | null {
  const read = () => glances.get(sessionId) ?? null;
  return useSyncExternalStore(subscribe, read, read);
}

/** The title to show for `sessionId` (its current one, else `fallback`). */
export function useSessionTitle(sessionId: string, fallback: string): string {
  return sessionDisplayTitle(useSessionGlance(sessionId), fallback);
}
