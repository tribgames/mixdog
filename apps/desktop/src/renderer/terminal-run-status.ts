// The state an agent's `terminal` run shows on its transcript row and on the
// dock's terminal button: running (blue) or finished (green), from the host's
// command activity of the terminal it ran in.
import type { TerminalActivityState } from '../shared/terminal-activity';
import { t } from './i18n';

export type TerminalRunState = 'running' | 'finished';

const latestRuns = new Map<string, { runId: string; at: number }>();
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

/** A run row seen in a transcript; the newest run per terminal is the one its activity describes. */
export function noteTerminalRun(terminalId: string, runId: string, at: number): void {
  const known = latestRuns.get(terminalId);
  if (known && (known.runId === runId || known.at > at)) return;
  latestRuns.set(terminalId, { runId, at });
  notify();
}

export function isLatestTerminalRun(terminalId: string, runId: string): boolean {
  const known = latestRuns.get(terminalId);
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
