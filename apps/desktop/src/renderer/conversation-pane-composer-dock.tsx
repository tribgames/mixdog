import {
  Activity,
  type ComponentProps,
  type RefObject,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';
import { BranchChip } from './BranchChip';
import { Composer, OrchestrationModeSelect, WorkflowSelect } from './Composer';
import { useSessionRouteChoices } from './model-controls';
import { useAgentRoom } from './agent-room-store';
import type { ComposerPickers } from './ComposerZone';
import type { ComposerSurface } from './composer-surface-layout';
import { useComposerLayout } from './composer-zones';
import { ProjectContextSelector } from './composer-support';
import { ComposerDock, preloadTurnReview } from './ComposerDock';
import type { ConversationProps } from './conversation-pane-props';
import { useComposerUserMessages } from './conversation-pane-user-messages';
import { ConversationDamageNotice, damagePlaceholder, useRepairSettled } from './conversation-damage';
import { syncTranscriptWidths } from './transcript-list-resize-patch';
import type { ConversationView } from './desktop-snapshot-store';
import type { RecordValue, TranscriptItem } from './desktop-types';
import type { ConversationIsland } from './use-conversation-island';
import type { ConversationSubmission } from './use-conversation-submission';
import { itemPlacesById, type PendingPromptItem } from './conversation-prompt-items';
import { SessionBranchPicker } from './session-branch-picker';
import { type SessionRailCategory, useHiddenSessionRailSections } from './session-rail-folds';
import { type PaneHandOver, PaneHandOverContext, sessionRailPlace, useSessionRailSlot } from './session-rail-layout';
import { PanePresentationContext } from './pane-presentation';
import { projectFolderRestored } from './project-file-changes';
import { SurfaceActiveContext, useSurfaceActive } from './surface-activity';
import { deferredModule, useDeferredModule } from './deferred-module';
import { useAgentChatSession } from './agent-chat-mode';
import { transcriptRowNamespace } from './transcript-virtual-cache';
import { useHeldPromptRestore } from './use-composer-prompt-restore';

// The panel's categories load with the first panel offered; until they have,
// the composer keeps the island and the controls the panel would take.
export const sessionRailModule = deferredModule(() => {
  void preloadTurnReview().catch(() => {});
  return import('./SessionRail');
});
export function preloadSessionRail(): Promise<unknown> {
  return sessionRailModule.load();
}

export type ConversationComposerDockProps = Pick<
  ConversationProps,
  | 'snapshot'
  | 'routeSnapshot'
  | 'sessionAddress'
  | 'selectedSessionId'
  | 'selectedUnavailable'
  | 'promotedDraftId'
  | 'transitioning'
  | 'composerFocusRequest'
  | 'projects'
  | 'showProjectSelector'
  | 'activeProjectPath'
  | 'activeProjectLabel'
  | 'onClearProject'
  | 'onSelectProject'
  | 'draftWorkflow'
  | 'onDraftWorkflow'
  | 'draftOrchestrationMode'
  | 'onDraftOrchestrationMode'
  | 'draftModelSelection'
  | 'onDraftModelSelection'
  | 'onRoutePreferenceApplied'
  | 'contextIndicator'
  | 'usageReadout'
  | 'goalIsland'
  | 'onOpenSessionDiff'
  | 'onOpenAgentSession'
  | 'onClearToNewTask'
  | 'onInheritSession'
  | 'onMoveSessionToProject'
  | 'onAddProject'
  | 'paneLeafId'
> & {
  draftMode: boolean;
  draftId: string;
  /** Agent mode: no coding chrome (branch, files, PR, workspace chips) and
   *  the one-line messenger composer. */
  agentMode?: boolean;
  reviewActive: boolean;
  dropTargetRef: RefObject<HTMLElement | null>;
  routeProject: string;
  island: ConversationIsland;
  submission: Pick<
    ConversationSubmission,
    'goalSubmissionId' | 'reviewItems' | 'steerItems' | 'pendingPromptIds' | 'holdSlashCommand' | 'actions'
  >;
  settledItems: TranscriptItem[];
  openFile: ComponentProps<typeof Composer>['onOpenFile'];
  recoveryScope: string;
  /** Messages held for the running turn's end, in the order they run (the queue tray on the prompt card). */
  heldItems: PendingPromptItem[];
  hasConversation: boolean;
};

/** The composer's route while the session it belongs to is not loaded. */
const UNLOADED_ROUTE = {
  provider: '',
  model: '',
  effort: '',
  fast: false,
  fastCapable: false,
  effortAuto: undefined,
  account: undefined,
  modelParameters: undefined,
  contextPercent: undefined,
  contextTokens: undefined,
};
const NOTHING_LOADED: never[] = [];

/** A route's own context size, when it reports one. */
function routeContextTokens(routeSnapshot: ConversationView): number | undefined {
  const tokens = Number(routeSnapshot.contextTokens);
  return tokens > 0 ? tokens : undefined;
}

/** What a new task chooses before its first message: project, workflow, delegation and branch. */
function newTaskPickers({
  snapshot,
  routeSnapshot,
  draftMode,
  draftId,
  transitioning,
  routeProject,
  projects,
  activeProjectPath,
  activeProjectLabel,
  onClearProject,
  onSelectProject,
  draftWorkflow,
  onDraftWorkflow,
  draftOrchestrationMode,
  onDraftOrchestrationMode,
  submission: { actions },
}: ConversationComposerDockProps): ComposerPickers {
  const routeBusy = !draftMode && Boolean(routeSnapshot.busy || routeSnapshot.commandBusy);
  return {
    project: (
      <ProjectContextSelector
        projects={projects}
        activePath={activeProjectPath}
        activeLabel={activeProjectLabel}
        disabled={transitioning || Boolean(snapshot.busy)}
        onClear={onClearProject}
        onSelect={onSelectProject}
      />
    ),
    route: (
      <>
        <WorkflowSelect
          workflow={(draftWorkflow || (routeSnapshot.workflow as RecordValue | null)) ?? null}
          disabled={transitioning || routeBusy}
          invokeResult={actions.composerInvokeResult}
          applySnapshot={actions.composerApplySnapshot}
          onDraftChange={onDraftWorkflow}
        />
        <OrchestrationModeSelect
          mode={draftOrchestrationMode ?? (draftMode ? null : routeSnapshot.orchestrationMode)}
          disabled={transitioning || routeBusy}
          invokeResult={actions.composerInvokeResult}
          applySnapshot={actions.composerApplySnapshot}
          onDraftChange={onDraftOrchestrationMode}
        />
      </>
    ),
    // Branch/worktree is picked in a new task only.
    branch: (
      <BranchChip
        sessionId={draftMode ? '' : String(routeSnapshot.sessionId || '')}
        draftId={draftId}
        projectPath={draftMode ? activeProjectPath : routeProject}
        disabled={transitioning || routeBusy}
        refreshKey={[
          Boolean(routeSnapshot.busy),
          Boolean(routeSnapshot.commandBusy),
          routeSnapshot.workspace?.revision ?? '',
          routeSnapshot.workspace?.cwd ?? '',
        ].join(':')}
      />
    ),
  };
}

/** Whether a session panel no longer shown (a dock at the pane's side covers it) holds its rows apart: once a commit
 *  has let its surface go, so its popups closed with it; at once when it is shown again. */
function useRailHeld(shown: boolean): boolean {
  const [held, setHeld] = useState(!shown);
  useLayoutEffect(() => setHeld(!shown), [shown]);
  return !shown && held;
}

/** Freeze composer ownership on the outgoing freeze-frame of a handover so a
 *  dock/rail change or late SessionRail module load never jumps the outgoing
 *  composer before the incoming surface swaps in. The panel's own Activity
 *  stays driven by the live `taken`, so an uncovered panel stays populated and
 *  a covered panel pauses immediately. */
function useComposerRailOwnership(
  taken: boolean,
  shown: boolean,
  hidden: readonly SessionRailCategory[],
  handOver: PaneHandOver
) {
  const lastSettledRef = useRef({ taken, shown, hidden });
  useLayoutEffect(() => {
    if (handOver !== 'outgoing') lastSettledRef.current = { taken, shown, hidden };
  }, [handOver, taken, shown, hidden]);
  return handOver === 'outgoing' ? lastSettledRef.current : { taken, shown, hidden };
}

/** Re-measure the transcript dock inset after ComposerIsland and Composer run
 *  their layout effects on entry, warm return, and rail ownership flips so the
 *  transcript never paints with a stale pre-collapse inset. `hiddenInRail`: the
 *  sections hidden in the shown panel; null without a panel. */
function useDockInsetResync(onScreen: boolean, hiddenInRail: readonly SessionRailCategory[] | null): void {
  const prevOnScreenRef = useRef(false);
  const prevHiddenRef = useRef(hiddenInRail);
  useLayoutEffect(() => {
    const wasOnScreen = prevOnScreenRef.current;
    prevOnScreenRef.current = onScreen;
    const railFlipped = prevHiddenRef.current !== hiddenInRail;
    prevHiddenRef.current = hiddenInRail;
    if (onScreen && (!wasOnScreen || railFlipped)) syncTranscriptWidths({ dockInset: true });
  }, [onScreen, hiddenInRail]);
}

/** Advances when a held prompt leaves `heldItems` by moving into the transcript
 *  (settled or steering), so the queue tray snaps instead of easing over 200ms. */
function useHeldPromotionSnap(
  scope: string,
  heldItems: readonly PendingPromptItem[],
  steerItems: readonly PendingPromptItem[],
  settledItems: readonly TranscriptItem[]
): number {
  const previous = useRef<{ scope: string; items: readonly PendingPromptItem[]; snap: number }>({
    scope,
    items: heldItems,
    snap: 0,
  });
  const prev = previous.current;
  let snap = prev.snap;
  if (prev.scope === scope && prev.items !== heldItems && prev.items.length > 0) {
    const current = new Set(heldItems.map((item) => String(item.id)));
    const removed = prev.items.map((item) => String(item.id)).filter((id) => !current.has(id));
    if (removed.length > 0) {
      const settled = itemPlacesById(settledItems);
      const promoted = removed.some(
        (id) => settled.has(id) || steerItems.some((item) => String(item.id) === id && item.steer !== 'held')
      );
      if (promoted) snap += 1;
    }
  }
  useLayoutEffect(() => {
    previous.current = { scope, items: heldItems, snap };
  }, [scope, heldItems, snap]);
  return snap;
}

/** The dock below the viewport: the island, the context bar, the review bar
 *  and the composer. */
export function ConversationComposerDock(props: ConversationComposerDockProps) {
  const {
    snapshot,
    routeSnapshot,
    sessionAddress,
    selectedSessionId,
    draftMode,
    draftId,
    agentMode = false,
    reviewActive,
    transitioning,
    composerFocusRequest,
    activeProjectPath,
    showProjectSelector,
    draftModelSelection,
    onDraftModelSelection,
    onRoutePreferenceApplied,
    contextIndicator,
    usageReadout,
    goalIsland,
    onOpenSessionDiff,
    onOpenAgentSession,
    onClearToNewTask,
    onInheritSession,
    dropTargetRef,
    routeProject,
    island,
    submission,
  } = props;
  const routeScope = String(routeSnapshot.sessionId || routeProject || 'new-task');
  const presentation = useContext(PanePresentationContext);
  const { actions } = submission;
  const userMessages = useComposerUserMessages(props.settledItems);
  const { wrapSubmit } = island;
  const submit = useMemo(() => wrapSubmit(actions.composerSubmit), [wrapSubmit, actions.composerSubmit]);
  const sessionChoices = useSessionRouteChoices({
    sessionId: draftMode || agentMode ? '' : String(routeSnapshot.sessionId || ''),
    workflow: (routeSnapshot.workflow as RecordValue | null) ?? null,
    mode: routeSnapshot.orchestrationMode,
    pendingWorkflow: routeSnapshot.pendingWorkflowSwitch === true,
    pendingMode: routeSnapshot.pendingOrchestrationModeSwitch === true,
    disabled: transitioning || Boolean(routeSnapshot.commandBusy),
    invokeResult: actions.composerInvokeResult,
    applySnapshot: actions.composerApplySnapshot,
  });
  const routeProvider = String(draftModelSelection?.provider || routeSnapshot.provider || '');
  const routeModel = String(draftModelSelection?.model || routeSnapshot.model || '');
  const sameSessionModel =
    !routeSnapshot.sessionModel ||
    (String(routeSnapshot.sessionProvider || '') === routeProvider &&
      String(routeSnapshot.sessionModel || '') === routeModel);
  const route = {
    provider: routeProvider,
    model: routeModel,
    effort: String(draftModelSelection ? (draftModelSelection.effort ?? '') : (routeSnapshot.effort ?? '')),
    turnEffort: draftModelSelection || !sameSessionModel ? '' : String(routeSnapshot.turnEffort || ''),
    fast: draftModelSelection?.fast ?? Boolean(routeSnapshot.fast),
    fastCapable: Boolean(routeSnapshot.fastCapable),
    effortAuto: draftModelSelection?.effortAuto ?? routeSnapshot.effortAuto,
    account: draftModelSelection ? draftModelSelection.account : routeSnapshot.accountPin,
    modelParameters:
      draftModelSelection?.modelParameters || (routeSnapshot.modelParameters as Record<string, string> | undefined),
    // A draft's route carries its own model's context (or none): the
    // snapshot's belongs to whatever model the engine last ran.
    contextPercent: draftModelSelection
      ? draftModelSelection.contextPercent
      : Number(routeSnapshot.contextPercent) || undefined,
    contextTokens: draftModelSelection ? draftModelSelection.contextTokens : routeContextTokens(routeSnapshot),
  };
  const routeSessionId = draftMode ? '' : String(routeSnapshot.sessionId || '');
  // From the click on, the composer belongs to the session the pane was pointed at. Until that session's lane lands the
  // pane still shows the outgoing one (or none), and nothing of the picked one is loaded: no route, turn, queue,
  // question, prompt handed back or message to rewind.
  const heldSessionId =
    !draftMode && selectedSessionId && selectedSessionId !== routeSessionId ? selectedSessionId : '';
  const held = Boolean(heldSessionId);
  const heldAgentMode = useAgentChatSession(heldSessionId);
  useHeldPromptRestore(
    held ? (routeSnapshot.promptRestore ?? null) : null,
    routeSessionId,
    actions.composerQueuedRestored
  );
  const damage = draftMode || held ? null : (routeSnapshot.damage ?? null);
  useRepairSettled(routeSessionId, Boolean(routeSnapshot.damage));
  // A bot's chat and a sub-agent's in the side dock cannot be forked.
  const openFork = !agentMode && props.paneLeafId ? () => actions.composerOnOpenCommandSurface('inherit') : undefined;
  const reviewSessionId = draftMode ? '' : String(sessionAddress || routeSnapshot.sessionId || '');
  const railSessionId = draftMode ? '' : reviewSessionId || String(snapshot.sessionId || '');
  const commandBusy = Boolean(routeSnapshot.commandBusy);
  const {
    effort: routeEffort,
    turnEffort: routeTurnEffort,
    fast: routeFast,
    fastCapable: routeFastCapable,
    effortAuto: routeEffortAuto,
    modelParameters: routeModelParameters,
    contextPercent: routeContextPercent,
    contextTokens: routeContextTokensValue,
  } = route;
  // The panel is drawn again when its model row changes, not with every snapshot of a running turn.
  const railModel = useMemo(
    () => ({
      provider: routeProvider,
      model: routeModel,
      effort: routeEffort,
      turnEffort: routeTurnEffort,
      fast: routeFast,
      fastCapable: routeFastCapable,
      effortAuto: routeEffortAuto,
      modelParameters: routeModelParameters,
      contextPercent: routeContextPercent,
      contextTokens: routeContextTokensValue,
      sessionId: railSessionId || routeSessionId,
      modelDisabled: transitioning,
      tuningDisabled: commandBusy || transitioning,
      invokeResult: actions.composerInvokeResult,
      applySnapshot: actions.composerApplySnapshot,
      onOpenSettings: actions.composerOnOpenSettings,
      onDraftModelSelection: draftMode ? onDraftModelSelection : undefined,
      onRoutePreferenceApplied,
    }),
    [
      routeProvider,
      routeModel,
      routeEffort,
      routeTurnEffort,
      routeFast,
      routeFastCapable,
      routeEffortAuto,
      routeModelParameters,
      routeContextPercent,
      routeContextTokensValue,
      railSessionId,
      routeSessionId,
      transitioning,
      commandBusy,
      actions.composerInvokeResult,
      actions.composerApplySnapshot,
      actions.composerOnOpenSettings,
      draftMode,
      onDraftModelSelection,
      onRoutePreferenceApplied,
    ]
  );
  const pendingInput = !draftMode && submission.steerItems.length > 0;
  const reviewBusy = Boolean(snapshot.busy || routeSnapshot.commandBusy);
  // The pane's session panel draws the session or draft the pane shows, from
  // its on-screen conversation only (sessionRailPlace); it takes that
  // conversation's island and the controls under its composer.
  const railSlot = useSessionRailSlot(props.paneLeafId ?? '');
  const onScreen = useSurfaceActive();
  const handOver = useContext(PaneHandOverContext);
  const SessionRail = useDeferredModule(sessionRailModule, { load: Boolean(railSlot.element) })?.default;
  // The slot publishes the new session in a layout effect, one commit after the draft submits.
  const promotingSlot = !draftMode && props.promotedDraftId && railSlot.draftId === props.promotedDraftId;
  // Commit island ownership immediately when the rail slot opens so the tall
  // composer island never flashes while rail space is reserved; gate composer
  // controls (`surface.hiddenInPanel` / `pickers`) on SessionRail so no frame
  // paints without controls in either surface.
  const railPlace = sessionRailPlace(railSlot, {
    sessionId: promotingSlot ? '' : railSessionId,
    draftId: draftMode ? draftId : props.promotedDraftId,
    onScreen,
    handOver,
  });
  const panelShown = Boolean(SessionRail) && railPlace.taken;
  // The panel takes the island and, of the composer's controls, those it shows itself. A section hidden in it keeps the
  // island's own hidden too, but for what ComposerDock keeps there.
  const {
    taken: composerRailTaken,
    shown: composerRailShown,
    hidden: hiddenSections,
  } = useComposerRailOwnership(railPlace.taken, panelShown, useHiddenSessionRailSections(), handOver);
  const infoInPanel = composerRailShown && !hiddenSections.includes('info');
  const railHost = SessionRail ? railPlace.host : null;
  // The panel portals into the sibling SessionRailCard outside the inert
  // conversation host: mark the outgoing rail host inert during handover so
  // old rows stay visible without firing actions on the previous session.
  useLayoutEffect(() => {
    if (!railHost || handOver !== 'outgoing') return undefined;
    railHost.inert = true;
    return () => {
      railHost.inert = false;
    };
  }, [railHost, handOver]);
  const contextControls = Boolean(showProjectSelector) && !agentMode;
  const railHeld = useRailHeld(panelShown);
  useDockInsetResync(onScreen, composerRailShown ? hiddenSections : null);
  const identityScope = draftMode ? `draft:${draftId || 'default'}` : selectedSessionId || sessionAddress || routeScope;
  const visibleSteerItems = held ? NOTHING_LOADED : submission.steerItems;
  const visibleHeldItems = held ? NOTHING_LOADED : (props.heldItems ?? NOTHING_LOADED);
  const heldTraySnap = useHeldPromotionSnap(
    held ? '' : identityScope,
    visibleHeldItems,
    visibleSteerItems,
    props.settledItems
  );
  let projectScope = routeProject;
  if (draftMode) projectScope = activeProjectPath;
  else if (held) projectScope = '';
  const workspace = routeSnapshot.workspace ?? null;
  const restoredAt = workspace?.restoredAt;
  const restoredFolder = workspace?.cwd;
  useEffect(() => {
    if (restoredAt && restoredFolder) projectFolderRestored(restoredFolder);
  }, [restoredAt, restoredFolder]);
  const branchPicker = useMemo<ComposerPickers>(
    () => ({
      branch: (
        <SessionBranchPicker
          sessionId={routeSessionId}
          reviewSessionId={reviewSessionId}
          workspace={workspace}
          projectPath={routeProject}
          workBusy={reviewBusy || pendingInput}
          onOpenSessionDiff={onOpenSessionDiff}
        />
      ),
    }),
    [routeSessionId, reviewSessionId, workspace, routeProject, reviewBusy, pendingInput, onOpenSessionDiff]
  );
  // The panel's Info rows are the pickers while it shows them.
  let pickers: ComposerPickers | undefined;
  if (!infoInPanel && !held) {
    if (contextControls) pickers = newTaskPickers(props);
    else if (composerRailShown && !draftMode && !agentMode) pickers = branchPicker;
  }
  // The panel repeats a running conversation's island, which the user may keep whole beside it; a new task's it does not.
  const { hideIslandBesidePanel } = useComposerLayout('conversation');
  const islandInPanel = !contextControls && hideIslandBesidePanel && composerRailTaken;
  const room = useAgentRoom(routeSessionId) !== null;
  const surface = useMemo<ComposerSurface>(
    () => ({
      draft: contextControls,
      chat: agentMode,
      room,
      hiddenInPanel: composerRailShown ? hiddenSections : undefined,
      islandBesidePanel: islandInPanel,
    }),
    [contextControls, agentMode, room, composerRailShown, hiddenSections, islandInPanel]
  );
  return (
    <>
      {SessionRail &&
        railHost &&
        createPortal(
          // A covered panel keeps its rows, scrolled where they were, and runs nothing (no reads, watches, timers,
          // observers or animations) until the commit that shows it again, where it catches up.
          <Activity mode={railHeld ? 'hidden' : 'visible'}>
            <SurfaceActiveContext.Provider value={panelShown}>
              <SessionRail
                sessionId={railSessionId}
                draftPromotion={Boolean(props.promotedDraftId)}
                reviewSessionId={railSessionId}
                workspace={workspace}
                projectPath={activeProjectPath}
                projectLabel={props.activeProjectLabel}
                routeProject={routeProject}
                projects={props.projects}
                agentMode={agentMode}
                goalSubmissionId={submission.goalSubmissionId}
                reviewItems={submission.reviewItems}
                reviewActive={reviewActive && panelShown}
                reviewBusy={reviewBusy}
                pendingInput={pendingInput}
                model={railModel}
                sessionChoices={sessionChoices}
                onOpenSessionDiff={onOpenSessionDiff}
                onOpenAgentSession={onOpenAgentSession}
                onMoveSessionToProject={props.onMoveSessionToProject}
                onAddProject={props.onAddProject}
                onOpenCommandSurface={actions.composerOnOpenCommandSurface}
                draft={
                  draftMode
                    ? {
                        draftId,
                        contextControls,
                        projectDisabled: transitioning || Boolean(snapshot.busy),
                        routeDisabled: transitioning,
                        workflow: props.draftWorkflow ?? null,
                        orchestrationMode: props.draftOrchestrationMode ?? null,
                        onClearProject: props.onClearProject,
                        onSelectProject: props.onSelectProject,
                        onWorkflow: props.onDraftWorkflow,
                        onOrchestrationMode: props.onDraftOrchestrationMode,
                      }
                    : undefined
                }
              />
            </SurfaceActiveContext.Provider>
          </Activity>,
          railHost
        )}
      <ComposerDock
        sessionId={draftMode ? '' : String(snapshot.sessionId || '')}
        goalIsland={goalIsland}
        goalSubmissionId={submission.goalSubmissionId}
        approval={island.approval}
        commandInput={island.commandInput}
        question={island.question}
        islandFlash={island.islandFlash}
        quotaCard={island.quotaCard}
        damage={damage && <ConversationDamageNotice sessionId={routeSessionId} damage={damage} onFork={openFork} />}
        quotaResume={island.quotaResume}
        onOpenSessionDiff={onOpenSessionDiff}
        onOpenAgentSession={onOpenAgentSession}
        workspace={draftMode ? null : workspace}
        pendingInput={pendingInput}
        showProjectSelector={showProjectSelector && !agentMode}
        agentMode={agentMode}
        reviewItems={submission.reviewItems}
        // A conversation laid out behind the one shown reads its island's segments too: they decide the dock's height,
        // which its rows are presented above.
        reviewActive={reviewActive || presentation.preparing}
        reviewBusy={reviewBusy}
        reviewSessionId={reviewSessionId}
        reviewCwd={routeProject}
        hiddenInPanel={islandInPanel ? hiddenSections : null}
        surface={surface}
      >
        <Composer
          onOpenFile={props.openFile}
          turnBusy={!held && Boolean(snapshot.busy)}
          commandBusy={!draftMode && !held && Boolean(routeSnapshot.commandBusy)}
          transitioning={transitioning}
          held={held}
          laneUnavailable={held && props.selectedUnavailable === true}
          focusRequest={composerFocusRequest}
          historyScope={draftMode ? `new-task:${activeProjectPath || 'local'}` : heldSessionId || routeScope}
          identityScope={identityScope}
          recoveryScope={held ? transcriptRowNamespace(heldSessionId) : props.recoveryScope}
          projectScope={projectScope}
          sessionId={heldSessionId || routeSessionId}
          hasConversation={held || props.hasConversation}
          promptHistoryList={held ? undefined : routeSnapshot.promptHistoryList}
          {...(held ? UNLOADED_ROUTE : route)}
          draftMode={draftMode}
          onDraftModelSelection={onDraftModelSelection}
          onRoutePreferenceApplied={onRoutePreferenceApplied}
          surface={surface}
          modelAside={held ? undefined : contextIndicator}
          sessionChoices={held ? undefined : sessionChoices}
          pickers={pickers}
          usageReadout={draftMode || held ? undefined : usageReadout}
          projectLabel={held ? '' : props.activeProjectLabel}
          agentMode={held ? heldAgentMode : agentMode}
          steerItems={visibleSteerItems}
          heldItems={visibleHeldItems}
          heldTraySnap={heldTraySnap}
          pendingSubmissionIds={held ? NOTHING_LOADED : submission.pendingPromptIds}
          onQueuedRestored={actions.composerQueuedRestored}
          onSlashHeld={submission.holdSlashCommand}
          promptRestore={draftMode || held ? null : (routeSnapshot.promptRestore ?? null)}
          userMessages={held ? NOTHING_LOADED : userMessages}
          submit={held ? actions.composerSubmit : submit}
          placeholderOverride={held ? undefined : island.answerHint}
          lockedPlaceholder={damage ? damagePlaceholder(damage, Boolean(openFork)) : undefined}
          abort={actions.composerAbort}
          invokeResult={actions.composerInvokeResult}
          applySnapshot={actions.composerApplySnapshot}
          onNewTask={actions.composerOnNewTask}
          onClearToNewTask={onClearToNewTask ? actions.composerOnClearToNewTask : undefined}
          onResumeSession={actions.composerOnResumeSession}
          onOpenSessions={actions.composerOnOpenSessions}
          onOpenProjects={actions.composerOnOpenProjects}
          onOpenSettings={actions.composerOnOpenSettings}
          onOpenCommandSurface={actions.composerOnOpenCommandSurface}
          onInherit={onInheritSession ? actions.composerOnInherit : undefined}
          paneActive={reviewActive}
          dropTargetRef={dropTargetRef}
        />
      </ComposerDock>
    </>
  );
}
