// The session panel's body: the session's state and actions as categories,
// each a section of its own in the order the user arranged, drawn into the
// pane's panel (SessionRailCard) from the conversation.
import { Fragment, memo, type ReactNode, useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { DesktopProjectSummary, DesktopSessionWorkspace } from '../shared/contract';
import { roomIdOfSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import type { ComposerIslandFlash } from './ComposerIsland';
import { useSessionJobs } from './ComposerIsland';
import { useSessionDiffOpeners, useTurnReviewBar } from './ComposerDock';
import { contextSlice, goalSlice, todoSlice } from './desktop-snapshot-store';
import type { TranscriptItem } from './desktop-types';
import { showDesktopToast } from './notifications';
import type { RouteSessionChoice } from './route-editor-panes';
import { useSessionChangesSettled } from './session-changes-store';
import { todoPresent, todoProgress } from './session-goal-presentation';
import { SessionGoalHost } from './session-goal-submission';
import { ChangesSection, GitSection } from './session-rail-changes';
import {
  SESSION_RAIL_CATEGORIES,
  SESSION_RAIL_DRAFT_FOLDS,
  type SessionRailCategory,
  useFoldedModelPickerRequest,
  useHiddenSessionRailSections,
  useSessionRailFolds,
  useSessionRailOrder,
} from './session-rail-folds';
import { GoalSection, TodoSection } from './session-rail-goal';
import {
  ContextSection,
  DraftInfoSection,
  type DraftRailInfo,
  InfoSection,
  type RailModelProps,
} from './session-rail-info';
import { AgentsSection, ShellsSection } from './session-rail-jobs';
import { useSessionRailMotion } from './session-rail-motion';
import { OutputsSection } from './session-rail-outputs';
import { sessionRailDragging, useRailSlice } from './session-rail-parts';
import { useSessionGoal } from './SessionGoalIsland';
import type { TurnReviewSegmentView } from './TurnReview';

export type SessionRailProps = {
  /** The pane's session (its lane's header view). */
  sessionId: string;
  /** The session's route address (its Changes and diffs). */
  reviewSessionId: string;
  workspace: DesktopSessionWorkspace | null;
  /** The session's project ('' for a task session) and its name. */
  projectPath: string;
  projectLabel: string;
  /** The folder the session works in (its Changes and branch reads). */
  routeProject: string;
  projects: DesktopProjectSummary[];
  agentMode: boolean;
  goalSubmissionId: string;
  reviewItems: TranscriptItem[];
  reviewActive: boolean;
  reviewBusy: boolean;
  pendingInput: boolean;
  model: RailModelProps;
  sessionChoices: RouteSessionChoice[];
  onOpenSessionDiff?: () => void;
  onOpenAgentSession?: (sessionId: string, title: string, ownerSessionId: string) => void;
  onMoveSessionToProject?: (sessionId: string, projectPath: string) => Promise<void>;
  onAddProject?: (onAdded?: (projectPath: string) => void) => void;
  onOpenCommandSurface(surface: 'context' | 'stats'): void;
  /** A New Task draft (no session yet): the panel holds its Info alone. */
  draft?: DraftRailInfo;
  draftPromotion?: boolean;
};

const flashToast = (flash: ComposerIslandFlash) => showDesktopToast(flash.text, 'info');

function SessionRailContent({
  session,
  settling,
  promotion,
  children,
}: {
  session: string;
  settling: boolean;
  promotion: boolean;
  children: ReactNode;
}) {
  const content = useRef<HTMLDivElement>(null);
  useSessionRailMotion(content, session, settling, promotion);
  return (
    // A section let go between two sections is still a drop: the order it was dragged to stays.
    // biome-ignore lint/a11y/noStaticElementInteractions: drag-and-drop drop target for rail section reordering
    <div
      ref={content}
      className="session-rail-content"
      onDragOver={(event) => {
        if (sessionRailDragging()) event.preventDefault();
      }}
      onDrop={(event) => {
        if (sessionRailDragging()) event.preventDefault();
      }}
    >
      {children}
    </div>
  );
}

// Each category is drawn for what it shows itself: the panel hears the session's jobs for the sections that list them, and
// the goal, the plan, the context and the usage each hear their own part of the lane.
const RailInfo = memo(InfoSection);
const RailAgents = memo(AgentsSection);
const RailShells = memo(ShellsSection);
const RailOutputs = memo(OutputsSection);
const RailGit = memo(GitSection);

type RailFoldProps = { sessionId: string; open: boolean; onToggle(): void };

const RailContext = memo(function RailContext({
  sessionId,
  open,
  onToggle,
  onOpenCommandSurface,
}: RailFoldProps & Pick<SessionRailProps, 'onOpenCommandSurface'>) {
  const snapshot = useRailSlice(sessionId, contextSlice);
  return (
    <ContextSection
      open={open}
      onToggle={onToggle}
      snapshot={snapshot}
      onViewDetails={() => onOpenCommandSurface('context')}
    />
  );
});

const RailGoal = memo(function RailGoal({ sessionId, open, onToggle }: RailFoldProps) {
  const goal = useSessionGoal(useRailSlice(sessionId, goalSlice));
  return <GoalSection model={goal} open={open} onToggle={onToggle} />;
});

const RailTodo = memo(function RailTodo({ sessionId, open, onToggle }: RailFoldProps) {
  const { todo: plan } = useRailSlice(sessionId, todoSlice);
  const folds = useSessionRailFolds(sessionId);
  const todo = todoPresent(plan) ? (plan ?? null) : null;
  return <TodoSection model={{ todo, progress: todoProgress(todo) }} folds={folds} open={open} onToggle={onToggle} />;
});

function SessionRailCategories(props: SessionRailProps & { onReady(session: string): void }) {
  const { sessionId, reviewSessionId, workspace, routeProject, agentMode } = props;
  const activeSessionId = reviewSessionId || sessionId;
  const folds = useSessionRailFolds(activeSessionId);
  const hidden = useHiddenSessionRailSections();
  const isShown = (category: SessionRailCategory) => !hidden.includes(category);
  // Info reads the jobs for its locked rows.
  const jobsShown = isShown('info') || isShown('agents') || isShown('shells');
  const jobs = useSessionJobs(jobsShown ? activeSessionId : '', isShown('agents') && folds.isOpen('agents'));
  const { snapshot } = jobs;
  const TurnReviewBar = useTurnReviewBar();
  const { openChanges, openChangeFile } = useSessionDiffOpeners(activeSessionId, props.onOpenSessionDiff);
  // No branch or worktree switch while anything of the session still works (the island's rule).
  const locked =
    props.reviewBusy || props.pendingInput || jobs.shellCount > 0 || jobs.agentRows.some((row) => !row.finished);
  const gitCwd = workspace?.cwd || routeProject;
  const changesEnabled = !agentMode && Boolean(gitCwd) && props.reviewActive && isShown('changes');
  const changesSettled = useSessionChangesSettled(gitCwd, activeSessionId, changesEnabled);
  const laneSettled = !activeSessionId || !jobsShown || Boolean(snapshot.sessionId);
  const settling = !laneSettled || (changesEnabled && (!TurnReviewBar || !changesSettled));
  const { onReady } = props;
  useLayoutEffect(() => {
    if (!settling) onReady(activeSessionId);
  }, [activeSessionId, settling, onReady]);
  const { toggle } = folds;
  const toggles = useMemo(
    () =>
      Object.fromEntries(SESSION_RAIL_CATEGORIES.map((category) => [category, () => toggle(category)])) as Record<
        SessionRailCategory,
        () => void
      >,
    [toggle]
  );
  const fold = (category: SessionRailCategory) => ({ open: folds.isOpen(category), onToggle: toggles[category] });
  const changesOpen = folds.isOpen('changes');
  const renderChanges = useCallback(
    (view: TurnReviewSegmentView) => (
      <ChangesSection
        open={changesOpen}
        onToggle={toggles.changes}
        view={view}
        cwd={gitCwd}
        onOpenChanges={openChanges}
        onOpenChangeFile={openChangeFile}
      />
    ),
    [changesOpen, toggles, gitCwd, openChanges, openChangeFile]
  );
  // A group room shows no model and no context (each member runs its own), here as under the composer.
  const room = Boolean(roomIdOfSession(activeSessionId));
  // The composer beside the panel is bare: the panel's Model row answers requestOpenModelPicker.
  const answersModelPicker = props.reviewActive && !room;
  useFoldedModelPickerRequest(answersModelPicker && isShown('info'), folds.isOpen('info'), () => folds.toggle('info'));
  const order = useSessionRailOrder();
  // Each category absent when it has nothing or is hidden; drawn in the user's order, so focus follows what is seen.
  const sections: Record<SessionRailCategory, ReactNode> = {
    info: (
      <RailInfo
        {...fold('info')}
        sessionId={activeSessionId}
        workspace={workspace}
        projectPath={props.projectPath}
        projectLabel={props.projectLabel}
        routeProject={routeProject || undefined}
        projects={props.projects}
        locked={locked}
        agentMode={agentMode}
        answersModelPickerRequests={answersModelPicker}
        model={props.model}
        sessionChoices={props.sessionChoices}
        onViewChanges={openChanges}
        onFlash={flashToast}
        onMoveSessionToProject={props.onMoveSessionToProject}
        onAddProject={props.onAddProject}
        onOpenCommandSurface={props.onOpenCommandSurface}
      />
    ),
    context: !room && (
      <RailContext {...fold('context')} sessionId={activeSessionId} onOpenCommandSurface={props.onOpenCommandSurface} />
    ),
    goal: <RailGoal {...fold('goal')} sessionId={activeSessionId} />,
    todo: <RailTodo {...fold('todo')} sessionId={activeSessionId} />,
    agents: (
      <RailAgents
        {...fold('agents')}
        sessionId={activeSessionId}
        agents={jobs.agentRows}
        poolRows={jobs.poolRows}
        busy={Boolean(snapshot.busy)}
        onOpenSession={props.onOpenAgentSession}
      />
    ),
    shells: (
      <RailShells {...fold('shells')} sessionId={activeSessionId} shells={jobs.jobRows} shellKeys={jobs.shellKeys} />
    ),
    outputs: <RailOutputs {...fold('outputs')} sessionId={activeSessionId} />,
    changes: !agentMode && TurnReviewBar && (
      <TurnReviewBar
        variant="segment"
        items={props.reviewItems}
        active={props.reviewActive}
        busy={props.reviewBusy}
        sessionId={activeSessionId}
        cwd={routeProject}
        onOpenChanges={openChanges}
        onOpenChangeFile={openChangeFile}
        renderSegment={renderChanges}
      />
    ),
    git: !agentMode && <RailGit {...fold('git')} sessionId={activeSessionId} cwd={gitCwd} />,
  };
  return order.filter(isShown).map((category) => <Fragment key={category}>{sections[category]}</Fragment>);
}

/** A draft's panel: its Info, folded and asking for the model picker as a session's does. */
function DraftRailCategories({ draft, ...props }: SessionRailProps & { draft: DraftRailInfo }) {
  const folds = useSessionRailFolds(SESSION_RAIL_DRAFT_FOLDS);
  const infoShown = !useHiddenSessionRailSections().includes('info');
  useFoldedModelPickerRequest(props.reviewActive && infoShown, folds.isOpen('info'), () => folds.toggle('info'));
  if (!infoShown) return null;
  return (
    <DraftInfoSection
      open={folds.isOpen('info')}
      onToggle={() => folds.toggle('info')}
      draft={draft}
      projectPath={props.projectPath}
      projectLabel={props.projectLabel}
      projects={props.projects}
      answersModelPickerRequests={props.reviewActive}
      model={props.model}
      onAddProject={props.onAddProject}
    />
  );
}

/** The panel's categories, in order, each absent when it has nothing. */
export default memo(function SessionRail(props: SessionRailProps) {
  const { draft } = props;
  const session = draft ? `new:${draft.draftId}` : props.reviewSessionId || props.sessionId;
  const [ready, setReady] = useState('');
  if (ready && ready !== session) setReady('');
  const promotion = !draft && Boolean(props.draftPromotion);
  return (
    <SessionGoalHost submissionId={props.goalSubmissionId}>
      <SessionRailContent session={session} settling={!draft && !promotion && session !== ready} promotion={promotion}>
        {draft ? (
          <DraftRailCategories {...props} draft={draft} />
        ) : (
          <SessionRailCategories {...props} onReady={setReady} />
        )}
      </SessionRailContent>
    </SessionGoalHost>
  );
});
