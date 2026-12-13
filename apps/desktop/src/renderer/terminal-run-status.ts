// The state an agent's `terminal` run shows on its transcript row and on the
// dock's terminal button: running (blue) or finished (green), from the host's
// command activity of the terminal it ran in.
import { useEffect } from 'react';
import type { TerminalActivityState } from '../shared/terminal-activity';
import { isDeletedSession } from './app-session-catalog';
import { t } from './i18n';

export type TerminalRunState = 'running' | 'finished';

/** Per session, the newest run seen for each terminal its transcript names. A deleted session's stay while a transcript
 *  still shows its rows (an overtaken run must keep reading as over) and go when the last one leaves, each time. */
const latestRuns = new Map<string, Map<string, { runId: string; at: number }>>();
/** Per session, the transcripts mounted on it now. */
const runHolders = new Map<string, number>();
/** Held sessions released as deleted while shown; the catalog may not have the core's deletion yet. */
const deletedHeld = new Set<string>();
/** Per session, terminals an agent ran in since the user last opened its terminal. */
const unseenRuns = new Map<string, Set<string>>();
const listeners = new Set<() => void>();
let version = 0;

function notify(): void {
  version += 1;
  for (const listener of [...listeners]) listener();
}

export function subscribeTerminalRuns(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export const terminalRunsVersion = (): number => version;

/** A run row seen in a transcript; the newest run per terminal is the one its activity describes. Recorded whether or
 *  not this device has the terminal's tab: a second device sees the rows before any run notice adopts it. */
export function noteTerminalRun(sessionId: string, terminalId: string, runId: string, at: number): void {
  const runs = latestRuns.get(sessionId) ?? new Map<string, { runId: string; at: number }>();
  const known = runs.get(terminalId);
  if (known && (known.runId === runId || known.at > at)) return;
  latestRuns.set(sessionId, runs.set(terminalId, { runId, at }));
  notify();
}

export function isLatestTerminalRun(sessionId: string, terminalId: string, runId: string): boolean {
  const known = latestRuns.get(sessionId)?.get(terminalId);
  return !known || known.runId === runId;
}

/** A run overtaken by a later one in its terminal is over. The latest one
 *  follows the terminal: running while a command runs, finished after; an
 *  unknown terminal (no shell integration, or gone) says nothing. */
export function terminalRunState(
  activity: TerminalActivityState | undefined,
  latest: boolean
): TerminalRunState | null {
  if (!latest) return 'finished';
  if (activity === 'running') return 'running';
  if (activity === 'finished' || activity === 'idle') return 'finished';
  return null;
}

/** The agent ran a command in `terminalId` without showing it. */
export function markTerminalRunUnseen(sessionId: string, terminalId: string): void {
  const ids = unseenRuns.get(sessionId) ?? new Set<string>();
  if (ids.has(terminalId)) return;
  unseenRuns.set(sessionId, new Set(ids).add(terminalId));
  notify();
}

/** The user opened the session's terminal: the button's dot goes. */
export function acknowledgeTerminalRuns(sessionId: string): void {
  if (unseenRuns.delete(sessionId)) notify();
}

/** A session was deleted for good: no dot waits on its terminals, and its runs go once no transcript shows it. */
export function releaseSessionTerminalRuns(sessionId: string): void {
  if (runHolders.has(sessionId)) deletedHeld.add(sessionId);
  else latestRuns.delete(sessionId);
  if (unseenRuns.delete(sessionId)) notify();
}

/** A transcript shows `sessionId`'s rows until the returned release. */
export function holdSessionTerminalRuns(sessionId: string): () => void {
  runHolders.set(sessionId, (runHolders.get(sessionId) ?? 0) + 1);
  return () => {
    const left = (runHolders.get(sessionId) ?? 1) - 1;
    if (left > 0) {
      runHolders.set(sessionId, left);
      return;
    }
    runHolders.delete(sessionId);
    if (deletedHeld.delete(sessionId) || isDeletedSession(sessionId)) latestRuns.delete(sessionId);
  };
}

export function useSessionTerminalRunsHold(sessionId: string): void {
  useEffect(() => holdSessionTerminalRuns(sessionId), [sessionId]);
}

/** A session terminal was closed for good (not restarted): no dot waits on it. Which of its runs was newest stays
 *  known for the session's rows. */
export function forgetTerminalRun(sessionId: string, terminalId: string): void {
  let changed = false;
  const ids = unseenRuns.get(sessionId);
  if (ids?.has(terminalId)) {
    const rest = new Set(ids);
    rest.delete(terminalId);
    if (rest.size) unseenRuns.set(sessionId, rest);
    else unseenRuns.delete(sessionId);
    changed = true;
  }
  if (changed) notify();
}

/** The dot on the dock's terminal button: running while any unseen run's
 *  terminal runs a command, finished once they all ended. */
export function terminalDockDotState(
  sessionId: string,
  activity: ReadonlyMap<string, TerminalActivityState>
): TerminalRunState | null {
  const ids = unseenRuns.get(sessionId);
  if (!ids) return null;
  const states = [...ids].map((id) => terminalRunState(activity.get(id), true));
  if (states.includes('running')) return 'running';
  return states.includes('finished') ? 'finished' : null;
}

export function terminalRunStateLabel(state: TerminalRunState): string {
  return state === 'running' ? t('Running a command in the terminal.') : t('Finished a command in the terminal.');
}
