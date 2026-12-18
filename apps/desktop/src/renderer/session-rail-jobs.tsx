// The session panel's Agents and Shells categories: the island's own rows and
// handlers (useSessionJobs), in the panel's sections.
import { useEffect, useMemo, useState } from 'react';
import type { IslandAgentRow } from './agent-activity-model';
import { clearableAgents } from './session-jobs';
import { type JobRow, shellFinishedLabel } from './background-jobs-model';
import { agentStateWords } from './agent-row-meta';
import {
  AgentGroupList,
  agentsHeadMark,
  agentsInProgress,
  islandAgentCounts,
  AgentsSummary,
  dismissShellRows,
  jobsTabMark,
  ShellJobItem,
  useAgentsUsage,
  widestClocks,
} from './ComposerIsland';
import { t } from './i18n';
import { ClearAgentsButton } from './island-agent-list';
import { ClearShellsButton } from './island-shell-list';
import { RailSection } from './session-rail-parts';
import { useShellStops } from './shell-job-controls';
import { ShellJobOutputView } from './ShellJobOutputView';
import { useClock } from './use-clock';

const shellTerminalStateWords = () => [
  ...new Set([{ status: 'cancelled' as const }, { exitCode: 0 }, { exitCode: 1 }].map(shellFinishedLabel)),
];

/** The state column's width, unseen, in its track: its widest clock whole and the widest word of its states
 *  (`words`), whatever the rows show. An agent's state longer than that wraps in the column (session-rail.css), so
 *  it is read whole and takes nothing from the names; a shell's column holds both its clocks and terminal state
 *  words so transitions never shift the command column. `element` follows the list (an item of a `ul`). */
function StateColumnSizer({
  clocks = widestClocks(),
  words,
  element = 'span',
}: {
  clocks?: string[];
  words: string[];
  element?: 'span' | 'li';
}) {
  const Cell = element;
  return (
    <Cell className="composer-island-col-sizer session-rail-state-col" aria-hidden="true" role="none">
      {clocks.map((clock) => (
        <span key={clock} className="agent-activity-elapsed" data-clock="">
          {clock}
        </span>
      ))}
      {words.map((word) => (
        <span key={word} className="agent-activity-elapsed">
          {word}
        </span>
      ))}
    </Cell>
  );
}

/** The Agents category: the island's agent list (AgentGroupList), one fold a
 *  kind and one line an agent; as To-do's, it is as tall as its open folds,
 *  with no scroll of its own. Its head ends with the mark and how many are in
 *  progress, neither with none in progress. Its foot
 *  is the agents' own usage, the Lead's usage being Info's row. A concluded
 *  row leaves on its own (ComposerIsland.tsx useAutoDismissConcluded). */
export function AgentsSection({
  sessionId,
  agents,
  shellKeys,
  poolRows,
  busy,
  open,
  onToggle,
  onOpenSession,
}: {
  sessionId: string;
  agents: IslandAgentRow[];
  shellKeys: ReadonlySet<string> | null;
  poolRows: Parameters<typeof useAgentsUsage>[0]['poolRows'];
  /** The session's turn runs: a settled turn asks for the usage again. */
  busy: boolean;
  open: boolean;
  onToggle(): void;
  onOpenSession?(sessionId: string, title: string, ownerSessionId: string): void;
}) {
  const shown = open && agents.length > 0;
  const usage = useAgentsUsage({ sessionId, agentRows: agents, poolRows, busy, open: shown });
  const { running } = islandAgentCounts(agents);
  const inProgress = agentsInProgress(agents);
  // Only an agent at work has a clock that moves.
  const clock = useClock(shown && running > 0);
  if (agents.length === 0) return null;
  const hasClearable = clearableAgents(agents).length > 0;
  return (
    <RailSection
      category="agents"
      title={t('Agents')}
      action={hasClearable ? <ClearAgentsButton sessionId={sessionId} agents={agents} shellKeys={shellKeys} /> : undefined}
      // At the head's end, as To-do writes its own: the mark, then how many are in progress.
      count={
        inProgress > 0 ? (
          <span className="session-rail-todo-figure">
            {agentsHeadMark(agents)}
            <span>{inProgress}</span>
          </span>
        ) : undefined
      }
      open={open}
      onToggle={onToggle}
      foot={<AgentsSummary usage={usage} />}
    >
      <AgentGroupList
        sessionId={sessionId}
        agents={agents}
        usage={usage}
        clock={clock}
        className="composer-island-jobs composer-island-agents schedules-list agent-pool-list"
        sizer={<StateColumnSizer words={agentStateWords()} />}
        kindsOpen={false}
        onOpenSession={onOpenSession}
      />
    </RailSection>
  );
}

export function ShellsSection({
  sessionId,
  shells,
  shellKeys,
  open,
  onToggle,
}: {
  sessionId: string;
  shells: JobRow[];
  shellKeys: ReadonlySet<string> | null;
  open: boolean;
  onToggle(): void;
}) {
  const running = shells.filter((row) => !row.finished).length;
  const clock = useClock(open && running > 0);
  const { stopOf, releasingOf, stop } = useShellStops(sessionId);
  const [selectedJob, setSelectedJob] = useState<JobRow | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: sessionId resets the selected shell job
  useEffect(() => {
    setSelectedJob(null);
  }, [sessionId]);
  const activeJob = useMemo(() => {
    if (!selectedJob) return null;
    return shells.find((row) => row.taskId && row.taskId === selectedJob.taskId) ?? selectedJob;
  }, [shells, selectedJob]);
  if (shells.length === 0 && !activeJob) return null;
  const hasClearable = shells.some((row) => row.finished);
  return (
    <RailSection
      category="shells"
      title={t('Shell')}
      action={
        hasClearable ? (
          <ClearShellsButton
            sessionId={sessionId}
            shells={shells}
            shellKeys={shellKeys}
            onClear={(finished) => {
              if (activeJob && finished.includes(activeJob)) setSelectedJob(null);
            }}
          />
        ) : undefined
      }
      // How many still run, with the mark; neither once none runs.
      count={
        running > 0 ? (
          <span className="session-rail-todo-figure">
            {jobsTabMark('shell', [], running)}
            <span>{running}</span>
          </span>
        ) : undefined
      }
      open={open}
      onToggle={onToggle}
      scroll={!activeJob}
    >
      {activeJob ? (
        <ShellJobOutputView
          sessionId={sessionId}
          row={activeJob}
          clock={clock}
          stop={stopOf(activeJob)}
          releasing={releasingOf(activeJob)}
          onBack={() => setSelectedJob(null)}
          onStop={stop}
          onDismiss={(dismissed) => dismissShellRows(sessionId, [dismissed], shellKeys)}
        />
      ) : (
        <ul className="composer-island-jobs">
          {shells.map((row) => (
            <ShellJobItem
              key={row.key}
              row={row}
              clock={clock}
              stop={stopOf(row)}
              releasing={releasingOf(row)}
              onStop={stop}
              onDismiss={(dismissed) => dismissShellRows(sessionId, [dismissed], shellKeys)}
              onSelect={setSelectedJob}
            />
          ))}
          <StateColumnSizer element="li" words={shellTerminalStateWords()} />
        </ul>
      )}
    </RailSection>
  );
}
