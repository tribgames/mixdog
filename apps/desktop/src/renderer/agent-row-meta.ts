import type { DesktopAgentActivityState } from '../shared/agent-activity';
import type { DesktopAgentPoolRow } from '../shared/contract';
import { t } from './i18n';
import { formatElapsed } from './text-format';
import { timeMs } from './transcript-primitives';
import { uiTimeUnit } from './ui-format';

/** When the turn an agent row counts from began (ms); 0 while the row shows no running time. */
export function agentClockStart(
  state: DesktopAgentActivityState,
  agent: Pick<DesktopAgentPoolRow, 'turnStartedAt'>
): number {
  return state === 'running' || state === 'waiting' ? timeMs(agent.turnStartedAt) : 0;
}

/** The right-column text of an agent row, shared by the Agents pane and the
 *  composer island: time while running (in `format`), otherwise the state in
 *  words. */
export function agentElapsedText(
  state: DesktopAgentActivityState,
  agent: Pick<DesktopAgentPoolRow, 'turnStartedAt'>,
  clock: number,
  format: (elapsed: number) => string = formatElapsed
): string {
  // Idle duration carries no information: a resting agent says only that it
  // rests. Time belongs to work.
  const start = agentClockStart(state, agent);
  if (start) return format(clock - start) || uiTimeUnit(0, 'second');
  if (state === 'running') return '';
  // Blocked on the user: what it waits for, never a running timer.
  return agentStateWord(state);
}

/** Every state an agent row can be in: a key each, so a state added to the type has to be named here. */
const ROW_STATES: Record<DesktopAgentActivityState, true> = {
  queued: true,
  running: true,
  'needs-user': true,
  waiting: true,
  'cancel-unconfirmed': true,
  cancelled: true,
  failed: true,
  done: true,
  unknown: true,
  idle: true,
};
export const AGENT_ROW_STATES = Object.keys(ROW_STATES) as DesktopAgentActivityState[];

/** Every word an agent row's state column can read besides a clock: agentElapsedText in each state with no turn
 *  clock to show. */
export function agentStateWords(): string[] {
  const words = AGENT_ROW_STATES.map((state) => agentElapsedText(state, { turnStartedAt: null }, 0));
  return [...new Set(words.filter(Boolean))];
}

/** An agent's state in words. */
export function agentStateWord(state: DesktopAgentActivityState): string {
  if (state === 'queued') return t('Queued');
  if (state === 'running') return t('Running');
  if (state === 'waiting') return t('Waiting for tasks');
  if (state === 'needs-user') return t('Waiting for approval');
  if (state === 'cancel-unconfirmed') return t('Cancel unconfirmed');
  if (state === 'cancelled') return t('Cancelled');
  if (state === 'failed') return t('Failed');
  if (state === 'done') return t('Completed');
  if (state === 'unknown') return t('Unknown');
  return t('Idle');
}
