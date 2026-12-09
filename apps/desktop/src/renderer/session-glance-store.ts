import { useSyncExternalStore } from 'react';
import type { DesktopSessionSummary } from '../shared/contract';
import { sessionDisplayTitle } from './session-display-title';

export interface SessionGlance {
  title: string;
  preview: string;
  working: boolean;
}

export interface ObservedCompactMeasurement {
  reading?: number | null;
  source?: string;
  updatedAt?: number | null;
}

let glances: ReadonlyMap<string, SessionGlance> = new Map();
const listeners = new Set<() => void>();
let compactEpochs: ReadonlyMap<string, number> = new Map();
const observedCompactEpochs = new Map<string, number>();
const compactEpochListeners = new Set<() => void>();
const compactEpochAdvanceListeners = new Set<
  (
    sessionId: string,
    epoch: number,
    source: 'catalog' | 'observed',
    observed?: ObservedCompactMeasurement
  ) => void
>();
const compactEpochPinChecks = new Set<(sessionId: string) => boolean>();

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
      for (const notify of [...compactEpochAdvanceListeners]) notify(sessionId, epoch, 'catalog');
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

function isObservedEpochPinned(sessionId: string): boolean {
  for (const check of compactEpochPinChecks) {
    if (check(sessionId)) return true;
  }
  return false;
}

/** Registers a predicate that pins a session's observed compaction epoch against capacity eviction. */
export function registerCompactEpochPinCheck(check: (sessionId: string) => boolean): () => void {
  compactEpochPinChecks.add(check);
  return () => compactEpochPinChecks.delete(check);
}

/** Records a compaction count observed directly from a backend status reply. Returns true when it advanced. */
export function recordObservedSessionCompactEpoch(sessionId: string, epoch: number | null): boolean {
  if (!sessionId || epoch === null) return false;
  const previous = observedCompactEpochs.get(sessionId);
  if (previous !== undefined && previous >= epoch) return false;
  observedCompactEpochs.delete(sessionId);
  observedCompactEpochs.set(sessionId, epoch);
  if (observedCompactEpochs.size > 128) {
    for (const candidate of observedCompactEpochs.keys()) {
      if (observedCompactEpochs.size <= 128) break;
      if (candidate === sessionId || isObservedEpochPinned(candidate)) continue;
      observedCompactEpochs.delete(candidate);
    }
  }
  return true;
}

/** Notifies listeners that an observed compaction count advanced for `sessionId`. */
export function notifyObservedSessionCompactEpoch(
  sessionId: string,
  epoch: number,
  observed?: ObservedCompactMeasurement
): void {
  if (!sessionId) return;
  for (const notify of [...compactEpochAdvanceListeners]) notify(sessionId, epoch, 'observed', observed);
  for (const listener of [...compactEpochListeners]) listener();
}

/** Latest catalog compaction count for `sessionId`, or null when absent from the catalog. */
export function sessionCompactEpoch(sessionId: string): number | null {
  if (!sessionId) return null;
  return compactEpochs.get(sessionId) ?? null;
}

/** Effective compaction epoch for `sessionId`: max of catalog and observed counts. */
export function effectiveSessionCompactEpoch(sessionId: string, catalogOverride?: number | null): number | null {
  if (!sessionId) return null;
  const catalog = catalogOverride !== undefined ? catalogOverride : (compactEpochs.get(sessionId) ?? null);
  const observed = observedCompactEpochs.get(sessionId) ?? null;
  if (catalog === null) return observed;
  if (observed === null) return catalog;
  return Math.max(catalog, observed);
}

/** Notified synchronously when a session's catalog or observed compaction count advances. */
export function onSessionCompactEpochAdvance(
  listener: (
    sessionId: string,
    epoch: number,
    source: 'catalog' | 'observed',
    observed?: ObservedCompactMeasurement
  ) => void
): () => void {
  compactEpochAdvanceListeners.add(listener);
  return () => compactEpochAdvanceListeners.delete(listener);
}

/** Reactive catalog compaction epoch for `sessionId`; null when absent from the catalog. */
export function useSessionCompactEpoch(sessionId: string): number | null {
  const read = () => (sessionId ? (compactEpochs.get(sessionId) ?? null) : null);
  return useSyncExternalStore(subscribeCompactEpochs, read, read);
}

/** Reactive effective compaction epoch (max of catalog and observed) for `sessionId`. */
export function useEffectiveSessionCompactEpoch(sessionId: string): number | null {
  const read = () => (sessionId ? effectiveSessionCompactEpoch(sessionId) : null);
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
