import type { ReactNode } from 'react';
import type { DesktopAgentActivityState } from '../shared/agent-activity';
import type { IslandAgentRow } from './agent-activity-model';
import type { JobKind } from './background-jobs-model';
import { MxIcon } from './MxIcon';
import { formatCompactElapsed } from './text-format';

/** Splits a localized phrase around its numeric count so the figure can carry
 *  its own ink and weight regardless of word order. */
export function splitCountPhrase(text: string, count: number): { before: string; num: string; after: string } | null {
  const token = String(count);
  const match = new RegExp(`(?:^|(?<!\\d))${token}(?!\\d)`).exec(text);
  if (!match) return null;
  return {
    before: text.slice(0, match.index),
    num: token,
    after: text.slice(match.index + token.length),
  };
}

/** A segment's words, plus the icon and bare count the narrow island shows
 *  instead (the count is painted from the attribute so it never joins the
 *  text content). */
export function IslandSegLabel({ text, count, icon }: { text: string; count: number; icon: string }) {
  const parts = splitCountPhrase(text, count);
  return (
    <>
      <MxIcon name={icon} size={14} className="composer-island-seg-icon" aria-hidden="true" />
      <span className="composer-island-seg-word">
        {parts ? (
          <>
            {parts.before}
            <span className="composer-island-seg-count">{parts.num}</span>
            {parts.after}
          </>
        ) : (
          text
        )}
      </span>
      <span className="composer-island-seg-num" data-count={count} aria-hidden="true" />
    </>
  );
}

/** Running work: one slowly pulsing dot (still under reduced motion). */
function JobsPulse() {
  return <span className="composer-island-pulse" aria-hidden="true" />;
}

/** An agent blocked on the user is marked for attention and never pulses;
 *  running agents pulse; a set that is only queued or waiting rests grey. */
function AgentMark({ working, needsUser = false }: { working: boolean; needsUser?: boolean }) {
  if (needsUser) return <MxIcon name="warning" size={14} className="composer-island-attention" aria-hidden="true" />;
  return <StateMark working={working} />;
}

/** Fixed-size mark slot: pulse and idle dot swap inside it without moving the pill. */
export function StateMark({ working }: { working: boolean }) {
  return (
    <span className="composer-island-mark-slot" aria-hidden="true">
      {working ? <JobsPulse /> : <span className="composer-island-dot composer-island-dot-idle" />}
    </span>
  );
}

/** A jobs panel title's leading mark: agent activity, a live pulse while a
 *  shell runs, or an idle dot when only finished shells remain. */
export function jobsTabMark(kind: JobKind, agents: IslandAgentRow[], runningShells: number): ReactNode {
  if (kind === 'agent') {
    return (
      <AgentMark
        working={agents.some(({ state }) => state === 'running' || state === 'cancel-unconfirmed')}
        needsUser={agents.some(({ state }) => state === 'needs-user')}
      />
    );
  }
  return <StateMark working={runningShells > 0} />;
}

/** A panel title's figures, written as its island segment writes them after its label ("Agents 2 ●"): how many are
 *  in progress, then `mark`; with none in progress, neither. */
export function HeadFigures({ count, mark }: { count: number; mark: ReactNode }) {
  if (count === 0) return null;
  return (
    <>
      <span className="composer-island-head-count">{count}</span>
      {mark}
    </>
  );
}

/** The agents' state mark for a head: while any is in progress, none otherwise. */
export function agentsHeadMark(agents: IslandAgentRow[]): ReactNode {
  return agentsInProgress(agents) > 0 ? jobsTabMark('agent', agents, 0) : null;
}

/** The listed agents at work, read by the pill segment and the session
 *  panel's Agents section. An agent waiting on its own tasks is still at work
 *  (its timer runs), so it counts as running. */
export function islandAgentCounts(agents: readonly IslandAgentRow[]) {
  const count = (...states: DesktopAgentActivityState[]) => agents.filter(({ state }) => states.includes(state)).length;
  return {
    running: count('running', 'waiting', 'cancel-unconfirmed'),
  };
}

/** How many listed agents are in progress: not finished (at work, queued, blocked on the user, or not yet settled by
 *  the pool), the agents a head's mark stands for. The heads, the kind lines and the pill count these, not every agent
 *  listed. */
export function agentsInProgress(agents: readonly IslandAgentRow[]): number {
  return agents.filter((row) => !row.finished).length;
}

/** A shell or agent row's clock under an hour and one under ten hours, at their widest digits. */
export const widestClocks = () => [formatCompactElapsed(3_599_000), formatCompactElapsed(35_999_000)];
