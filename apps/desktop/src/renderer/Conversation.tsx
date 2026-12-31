import { memo, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { paneComposerRouteView } from './desktop-snapshot-store';
import { HandoffQuestionsContext } from './agent-task-line';
import { roomIdOfSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import { useAgentChatSession, useDeletedBotSession } from './agent-chat-mode';
import { t } from './i18n';
import { AgentChatIntro } from './agent-chat-header';
import { conversationKeyDownCapture } from './conversation-support';
import { ConversationTranscript } from './conversation-pane-transcript';
import { useConversationPaintHandoff } from './conversation-pane-paint-handoff';

import type { ConversationProps } from './conversation-pane-props';
import { useConversationTimeline } from './use-conversation-timeline';
import { turnRowsRevealOf } from './conversation-turn-index';
import { trailingTurnRuns, useConversationLinkSurfaces } from './use-conversation-link-surfaces';
import { runningTurnKeyOf } from './turn-preview-model';
import { useConversationApprovals } from './use-conversation-approvals';
import { useConversationReaderAtEnd, useConversationReleaseHold } from './conversation-release';
import { ConversationComposerDock } from './conversation-pane-composer-dock';
import { useConversationIsland } from './use-conversation-island';
import { useConversationRowRenderer } from './use-conversation-row-renderer';
import { TurnEndWorkContext } from './transcript-status';
import { TurnLoopContext } from './turn-loop';
import { TranscriptEnteringContext } from './use-transcript-text-reveal';
import { useConversationSubmission } from './use-conversation-submission';
import { useConversationTranscriptSource } from './use-conversation-transcript-source';
import { useConversationViewport } from './use-conversation-viewport';
import { useSteerActions } from './steer-actions';
import { ComposerQueueTray } from './composer-queue-tray';
import { ComposerTray } from './ComposerTray';
import { MessageUndoProvider, useUndoLocked } from './message-undo';
import { useSessionEntry } from './transcript-list-reader-place';
import { ConversationFindBar, isConversationFindChord, useConversationFind } from './ConversationFindBar';
import { ConversationFindQueryContext } from './conversation-find-hint';
import { useMobileRemoteSurface } from './mobile-surface';
import { isRemoteLinkAway, subscribeRemoteLink } from './remote-connection-state';

/** Whether `revision` is a new defined value in this commit: true until the commit that shows it has landed. A revision that
 *  goes away is no arrival. */
function useRevisionArrival(revision: string | number | undefined): boolean {
  const [painted, setPainted] = useState(revision);
  // The live row also subscribes on its own. End the arrival on commit, not on the shell's next update.
  useLayoutEffect(() => {
    if (revision !== painted) setPainted(revision);
  }, [revision, painted]);
  return revision !== undefined && revision !== painted;
}

/** Its pane also renders for what only the pane shows (a cover, a hold): the same props are the same conversation. */
export const Conversation = memo(function Conversation(props: ConversationProps) {
  const {
    snapshot,
    routeSnapshot,
    transitioning,
    onOpenSettings,
    activeProjectPath,
    draftMode = false,
    draftId = '',
    renderAssistantRow,
    readOnly: readOnlyView = false,
    reviewActive = true,
    surfaceVisible = true,
    warmPaintHandoff = false,
    transcriptPending = false,
    onEntryRevealed,
    onEntryStalled,
    onTranscriptHiddenChange,
  } = props;
  // Every effect below runs in the order its hook is called here: viewport,
  // approvals, paint handoff, prompt release (submission), timeline, quota.
  const routeSessionId = String(routeSnapshot.sessionId || '');
  const agentMode = useAgentChatSession(draftMode ? '' : routeSessionId);
  // A deleted bot's chat stays to read: no composer, cards or retries.
  const botDeleted = useDeletedBotSession(draftMode ? '' : routeSessionId);
  const readOnly = readOnlyView || botDeleted;
  const phone = useMobileRemoteSurface();
  // A phone hands over before the lane arrives. The transcript still belongs to its pane's session, but the
  // composer must wait for the real route before treating it as loaded.
  const waitingForLane = phone && transcriptPending;
  const transcriptSessionId = draftMode ? '' : waitingForLane ? props.sessionAddress || routeSessionId : routeSessionId;
  const transcriptSessionKey = transcriptSessionId || 'new-task';
  useSessionEntry(transcriptSessionId, waitingForLane);
  const view = useConversationViewport({ transcriptSessionKey, transcriptPending });
  // Pane-local session runtime addressing: abort and tool approvals always target the
  // session THIS surface renders, never the globally active route.
  const routeSessionIdRef = useRef('');
  routeSessionIdRef.current = routeSessionId;
  // A read-only view renders no composer dock and a parked one is off
  // screen: their browser approvals float instead.
  const approvals = useConversationApprovals(snapshot, routeSessionIdRef, { docked: !readOnly && surfaceVisible });
  const { suppressDraftSubmitPaintHandoff, visibleWarmPaintHandoff } = useConversationPaintHandoff(
    draftMode,
    warmPaintHandoff
  );
  // The rows' lane: held over the page's return while everything else reads the live one.
  const rowsSnapshot = props.transcriptSnapshot ?? snapshot;
  const source = useConversationTranscriptSource({
    snapshot: rowsSnapshot,
    historySessionId: draftMode ? '' : routeSessionId,
    transcriptSessionKey,
    transcriptPending,
    timelineMounted: view.timelineMounted,
    suppressDraftSubmitPaintHandoff,
    following: view.follow.following,
    agentMode,
  });
  // The live rows: a history window the reader scrolled into is the
  // timeline's alone. They are read with their own turn keys (`timeline.liveTurnKeys`).
  const settledItems = source.liveSettledItems;
  const submission = useConversationSubmission(props, {
    draftMode,
    settledItems,
    transcriptSessionKey,
    promotedOwnDraft: source.promotedOwnDraft,
    routeSessionIdRef,
    armFollow: view.follow.arm,
    resetTranscriptToLive: source.resetTranscriptToLive,
    suppressDraftSubmitPaintHandoff,
  });
  const { actions, optimisticActivityStartedAt, transcriptPendingPromptItems: pendingItems } = submission;
  // A running turn, or prompts still waiting to run, keep the conversation; so
  // does a prompt sent behind a turn that failed to send, whose "Send again"
  // row is the only place it lives.
  const working =
    Boolean(snapshot.busy || snapshot.commandBusy) ||
    (Array.isArray(snapshot.queued) && snapshot.queued.length > 0) ||
    pendingItems.length > 0 ||
    submission.steerItems.length > 0;
  useConversationReleaseHold(() => working);
  useConversationReaderAtEnd(view.follow.following);
  // An undo in flight holds the turn cards too: their revert and keep would change files under it.
  const undoLocked = useUndoLocked(draftMode ? '' : routeSessionId, routeSnapshot.pendingUndo);
  // A waiting question is read at action time (the island resolves it below).
  const answerQuestionRef = useRef<((reply: string) => Promise<unknown>) | null>(null);
  const steer = useSteerActions({
    steerItems: submission.steerItems,
    turnId: typeof snapshot.turnId === 'string' ? snapshot.turnId : '',
    sessionId: draftMode ? '' : routeSessionId,
    recoveryScope: source.transcriptIdentity.current,
    invokeResult: actions.composerInvokeResult,
    applySnapshot: actions.composerApplySnapshot,
    submit: actions.composerSubmit,
    answerQuestion: answerQuestionRef,
    onTaken: actions.composerQueuedRestored,
  });
  const steerItems = steer.visibleSteerItems;
  // An entry is not waited on while the phone is away from its PC: its bound starts again on the return.
  const linkAway = useSyncExternalStore(subscribeRemoteLink, isRemoteLinkAway);
  const timeline = useConversationTimeline({
    view,
    source,
    sessionKey: transcriptSessionKey,
    draftMode,
    snapshot: rowsSnapshot,
    pendingItems,
    steerItems,
    optimisticActivityStartedAt,
    // A group room's band is its typing slot (use-conversation-row-renderer.ts).
    room: Boolean(roomIdOfSession(routeSessionId)),
    agentMode,
    listHeld: waitingForLane || props.transcriptListHeld,
    onEntryRevealed,
    onEntryStalled: linkAway ? undefined : onEntryStalled,
    onTranscriptHiddenChange,
  });
  const { renderTranscriptRow, turnLoop, turnEndWork } = useConversationRowRenderer({
    snapshot: rowsSnapshot,
    sessionWork: props.sessionWork,
    controlsBusy: Boolean(snapshot.busy),
    disclosureScope: String(routeSnapshot.sessionId || 'new-task'),
    readOnly,
    transitioning,
    renderAssistantRow,
    onOpenSettings,
    ...timeline.rowItems,
    optimisticActivityStartedAt,
    submit: actions.composerSubmit,
    resumeTurn: actions.composerResumeTurn,
    questionCard: readOnly ? null : approvals.questionCard,
    agentMode,
    historyStart: source.transcriptHistoryStart,
  });
  const find = useConversationFind({
    rows: timeline.transcriptRows,
    sessionKey: transcriptSessionKey,
    sessionId: draftMode ? '' : routeSessionId,
    viewport: view.viewport,
    pauseFollow: view.follow.pause,
    toEnd: timeline.jumpToLatest,
    older:
      source.transcriptHasOlder === true
        ? { load: timeline.loadOlderHistory, reading: Boolean(source.transcriptOlderReading) }
        : null,
    offered: surfaceVisible,
  });
  const caughtUp =
    phone && (rowsSnapshot.snapshotRevision !== undefined || rowsSnapshot.catchUpRevision !== undefined)
      ? `${rowsSnapshot.snapshotRevision}:${rowsSnapshot.catchUpRevision}`
      : undefined;
  // The phone's caught-up feed, or the lane the pane shows on the page's return (every surface).
  const caughtUpArrives = useRevisionArrival(caughtUp);
  const returnArrives = useRevisionArrival(props.restoreRevision);
  const restoring = caughtUpArrives || returnArrives;
  const reveal = turnRowsRevealOf(timeline.transcriptRows);
  const links = useConversationLinkSurfaces(props, {
    // Per-turn changed-files cards. A read-only view mounts none: their
    // Undo/Reapply mutate the session.
    turnChangesSessionId: draftMode || readOnly ? '' : routeSessionId,
    turnChangesBusy: Boolean(snapshot.busy || snapshot.commandBusy) || undoLocked,
    turnChangesRunning: reveal
      ? reveal.trailingTurnRunning
      : trailingTurnRuns(snapshot.busy, pendingItems.length, timeline.pastLastEnd),
    trailingCheckpointShown: reveal ? reveal.trailingCheckpointShown : timeline.trailingCheckpointShown,
    // With no prompt pending, the last settled item is the running turn's, unless it is the end of the turn before.
    runningTurnKey: trailingTurnRuns(snapshot.busy, pendingItems.length, timeline.turnPastEnd)
      ? runningTurnKeyOf(settledItems, timeline.liveTurnKeys, timeline.liveTurnKeys.at(-1) ?? '')
      : '',
  });
  const island = useConversationIsland({
    approvals,
    draftMode,
    snapshot,
    routeSnapshot,
    settledItems,
    settledTurnKeys: timeline.liveTurnKeys,
    pendingPromptCount: pendingItems.length,
    actions,
  });
  answerQuestionRef.current = island.answerQuestion ?? null;
  const routeProject = String(routeSnapshot.currentProject || routeSnapshot.project || routeSnapshot.cwd || '');
  const itemCount = source.liveItemCount + pendingItems.length + steerItems.length;
  // The handed-off sessions' questions, at their hand-off lines.
  const handoffQuestions = snapshot.handoffQuestions;
  const relay = approvals.relay;
  const relayId = relay?.id ?? '';
  const relayDrafts = relay?.draftsRef;
  const handoffQuestionsContext = useMemo(() => {
    if (readOnly || draftMode || !routeSessionId || !handoffQuestions?.length) return null;
    return {
      chatSessionId: routeSessionId,
      questions: handoffQuestions,
      agentMode,
      relay: relayId && relayDrafts ? { id: relayId, draftsRef: relayDrafts } : null,
    };
  }, [readOnly, draftMode, routeSessionId, handoffQuestions, agentMode, relayId, relayDrafts]);

  return (
    <MessageUndoProvider
      steer={readOnly ? null : steer.context}
      sessionId={draftMode ? '' : routeSessionId}
      pendingUndo={routeSnapshot.pendingUndo}
      damaged={Boolean(routeSnapshot.damage)}
      enabled={!readOnly && !draftMode}
    >
      <section
        className={`conversation${readOnly ? ' conversation-read-only' : ''}`}
        ref={view.conversation}
        data-chat-mode={agentMode ? 'agent' : undefined}
        // A restore's commit stands at once, as an entry does: what it changes lands without easing.
        data-transcript-entering={timeline.transcriptRevealed && !restoring ? undefined : 'true'}
        onKeyDownCapture={(event) => {
          if (isConversationFindChord(event.nativeEvent)) {
            event.preventDefault();
            event.stopPropagation();
            find.openFind();
            return;
          }
          conversationKeyDownCapture(event, {
            readOnly,
            viewport: view.viewport,
            onTranscriptKey: view.follow.handleKeyDown,
          });
        }}
      >
        {find.open && <ConversationFindBar find={find} docked={phone} />}
        <HandoffQuestionsContext.Provider value={handoffQuestionsContext}>
          <ConversationFindQueryContext.Provider value={find.open ? find.query : ''}>
            <TurnLoopContext.Provider value={turnLoop}>
              <TurnEndWorkContext.Provider value={turnEndWork}>
                <TranscriptEnteringContext.Provider value={restoring ? 'restore' : timeline.transcriptEntering}>
                  <ConversationTranscript
                    view={view}
                    source={source}
                    timeline={timeline}
                    links={links}
                    sessionKey={transcriptSessionKey}
                    busy={Boolean(snapshot.busy || snapshot.commandBusy)}
                    draftMode={draftMode}
                    routeSessionId={routeSessionId}
                    activeProjectPath={activeProjectPath}
                    transitioning={transitioning}
                    pendingPromptCount={pendingItems.length}
                    visibleWarmPaintHandoff={visibleWarmPaintHandoff}
                    project={routeProject}
                    renderRow={renderTranscriptRow}
                    itemCount={itemCount}
                    cover={props.transcriptCover}
                    intro={agentMode ? <AgentChatIntro sessionId={routeSessionId} /> : undefined}
                    agentMode={agentMode}
                  />
                </TranscriptEnteringContext.Provider>
              </TurnEndWorkContext.Provider>
            </TurnLoopContext.Provider>
          </ConversationFindQueryContext.Provider>
        </HandoffQuestionsContext.Provider>
        {/* The dock is the column's in-flow sibling below the transcript's shell;
          the scroller runs on under it, so its height changes move the
          timeline's bottom inset (transcript-list-dock-inset.ts), never the
          viewport's size. */}
        {!readOnly && (
          <ConversationComposerDock
            {...props}
            snapshot={paneComposerRouteView(snapshot)}
            routeSnapshot={paneComposerRouteView(routeSnapshot)}
            draftMode={draftMode}
            draftId={draftId}
            agentMode={agentMode}
            reviewActive={reviewActive}
            dropTargetRef={view.conversation}
            routeProject={routeProject}
            island={island}
            submission={submission}
            settledItems={settledItems}
            openFile={links.openFile}
            recoveryScope={source.transcriptIdentity.current}
            heldItems={steer.heldItems}
            hasConversation={itemCount > 0 || (Array.isArray(snapshot.queued) && snapshot.queued.length > 0)}
          />
        )}
        {/* A read-only view mounts no composer: its held messages keep their tray, with no actions (no steering context). */}
        {readOnly && (!botDeleted || steer.heldItems.length > 0) && (
          <ComposerTray scope={routeSessionId}>
            {steer.heldItems.length > 0 && (
              <div className="composer-region">
                <ComposerQueueTray items={steer.heldItems} />
              </div>
            )}
          </ComposerTray>
        )}
        {botDeleted && (
          <p className="conversation-deleted-notice" role="status">
            {t('This bot was deleted.')}
          </p>
        )}
      </section>
    </MessageUndoProvider>
  );
});
