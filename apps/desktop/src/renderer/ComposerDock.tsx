import {
  type CSSProperties,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { ApprovalOpenSessionContext } from './approval-prompt';
import { deferredModule, useDeferredModule } from './deferred-module';
import { ComposerIslandTabs, IslandSegmentPending } from './composer-island-state';
import {
  ComposerIsland,
  type ComposerIslandFlash,
  type ComposerIslandQuotaResume,
  rememberedSlotHeight,
} from './ComposerIsland';
import { ComposerQuotaCard, type ComposerQuotaCardModel } from './ComposerQuotaCard';
import { ComposerTray } from './ComposerTray';
import type { DesktopSessionWorkspace } from '../shared/contract';
import type { TranscriptItem } from './desktop-types';
import { checkedOutBranch } from './checkout-branch';
import { BranchIslandSegment } from './WorktreeIslandSegment';
import { IslandGitSegment } from './IslandGitSegment';
import { SessionGoalHost } from './session-goal-submission';
import type { SessionRailCategory } from './session-rail-folds';
import { requestSessionDiffFile, requestSessionDiffList } from './session-diff-focus';
import { useSurfaceActive } from './surface-activity';
import { type ComposerSurface, inLine } from './composer-surface-layout';
import { ComposerItemSlots, useComposerView } from './composer-zones';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { syncTranscriptWidths } from './transcript-list-resize-patch';
import { useStableEvent } from './use-stable-event';

// The changed-files segment only paints for a file-touching turn, so its diff
// analysis stays out of the first-screen bundle.
export const turnReviewModule = deferredModule(() => import('./TurnReview'));
export function preloadTurnReview(): Promise<unknown> {
  return turnReviewModule.load();
}

/** Just over the island's own 2.5 s flash, so one showing completes. */
const WORKTREE_FLASH_MS = 2_600;

interface ComposerDockProps {
  /** The pane's visible session ('' while hidden or a draft): the island's
   *  background jobs read its lane. */
  sessionId: string;
  goalIsland?: ReactNode;
  /** Closes previous-turn Goal chrome with the optimistic row (see
   *  session-goal-submission). */
  goalSubmissionId: string;
  /** The live tool approval card; the island grows into it. */
  approval?: ReactNode;
  /** The notice of a command that may be asking for input, between the island and the composer. */
  commandInput?: ReactNode;
  /** The id of the question that waits in the transcript, '' without one. */
  question?: string;
  islandFlash?: ComposerIslandFlash | null;
  /** The quota card, over that notice. */
  quotaCard?: ComposerQuotaCardModel | null;
  /** The notice of a damaged conversation, in the quota card's place: no resume can go on in it. */
  damage?: ReactNode;
  quotaResume?: ComposerIslandQuotaResume | null;
  showProjectSelector: boolean;
  /** Agent mode: the island carries no branch, files or PR segment. */
  agentMode?: boolean;
  reviewItems: TranscriptItem[];
  reviewActive: boolean;
  reviewBusy: boolean;
  reviewSessionId: string;
  reviewCwd: string;
  /** The files segment opens the pane's side dock on the session diff; when
   *  absent (no dock) it expands the island to the turn's file list. */
  onOpenSessionDiff?: () => void;
  /** The jobs panel opens an agent's session. */
  onOpenAgentSession?: (sessionId: string, title: string, ownerSessionId: string) => void;
  /** The session's live workspace: a git checkout adds the island's branch segment. */
  workspace?: DesktopSessionWorkspace | null;
  /** A message sent behind the running turn waits to be read: the branch
   *  segment cannot switch. */
  pendingInput?: boolean;
  /** The sections the user hid in the session panel beside the pane; null without the panel. The panel shows the
   *  session's state, and a section hidden there stays hidden in the island too, but for what must stay in reach and
   *  has no other place: an unfinished goal, and shells while one runs. */
  hiddenInPanel?: readonly SessionRailCategory[] | null;
  /** Which of the user's elements the conversation has. */
  surface?: ComposerSurface;
  children: ReactNode;
}

/** The changed-files segment's component, once its module has loaded. */
export function useTurnReviewBar() {
  return useDeferredModule(turnReviewModule)?.TurnReviewBar;
}

/** True while a new `flash` (by key) is showing: the island's own 2.5 s and a
 *  little more. Beside the session panel the island is kept for it, so an
 *  approval settled on another device still says so. */
function useFlashShowing(flash: ComposerIslandFlash | null | undefined): boolean {
  const [showing, setShowing] = useState('');
  const seen = useRef('');
  const key = flash?.key ?? '';
  useEffect(() => {
    if (!key || key === seen.current) return undefined;
    seen.current = key;
    setShowing(key);
    const timer = window.setTimeout(() => setShowing(''), WORKTREE_FLASH_MS);
    return () => window.clearTimeout(timer);
  }, [key]);
  // A key not yet seen shows from its first render, so the island holding it is not dropped for a frame.
  return Boolean(key) && (key !== seen.current || showing === key);
}

/** View changes and one file's diff, in the pane's side dock (absent where
 *  the surface has no dock): the island's files and branch segments and the
 *  session panel open them alike. */
export function useSessionDiffOpeners(reviewSessionId: string, onOpenSessionDiff: (() => void) | undefined) {
  const openSessionDiff = useStableEvent(() => onOpenSessionDiff?.());
  const hasSessionDiff = Boolean(onOpenSessionDiff);
  const openChanges = useMemo(
    () =>
      hasSessionDiff
        ? () => {
            requestSessionDiffList(reviewSessionId);
            openSessionDiff();
          }
        : undefined,
    [hasSessionDiff, openSessionDiff, reviewSessionId]
  );
  const openChangeFile = useMemo(
    () =>
      hasSessionDiff
        ? (path: string) => {
            requestSessionDiffFile(reviewSessionId, path);
            openSessionDiff();
          }
        : undefined,
    [hasSessionDiff, openSessionDiff, reviewSessionId]
  );
  return { openChanges, openChangeFile };
}

/** The address of a new task's island: the first conversation's carries its height on. */
const NEW_TASK_ISLAND = 'new-task';

/** The chrome stacked above the prompt input, the composer itself the last child: the island and a session's
 *  notices. */
export function ComposerDock({
  sessionId,
  goalIsland,
  goalSubmissionId,
  approval,
  commandInput,
  question = '',
  islandFlash,
  quotaCard,
  damage,
  quotaResume,
  showProjectSelector,
  agentMode = false,
  reviewItems,
  reviewActive,
  reviewBusy,
  reviewSessionId,
  reviewCwd,
  onOpenSessionDiff,
  onOpenAgentSession,
  workspace,
  pendingInput = false,
  hiddenInPanel = null,
  surface,
  children,
}: ComposerDockProps) {
  const [worktreeFlash, setWorktreeFlash] = useState<{ sessionId: string; flash: ComposerIslandFlash } | null>(null);
  useEffect(() => {
    if (!worktreeFlash) return undefined;
    const timer = window.setTimeout(() => setWorktreeFlash(null), WORKTREE_FLASH_MS);
    return () => window.clearTimeout(timer);
  }, [worktreeFlash]);
  const TurnReviewBar = useTurnReviewBar();
  const { openChanges, openChangeFile } = useSessionDiffOpeners(reviewSessionId, onOpenSessionDiff);
  const openAgentSessionEvent = useStableEvent((agentSessionId: string, title: string, ownerSessionId: string) =>
    onOpenAgentSession?.(agentSessionId, title, ownerSessionId)
  );
  const openAgentSession = onOpenAgentSession ? openAgentSessionEvent : undefined;
  // The approval card's "세션 열기": the asking sub-agent's session, owned by this chat.
  const openApprovalSession = useMemo(
    () => (openAgentSession ? (agentSessionId: string) => openAgentSession(agentSessionId, '', reviewSessionId) : null),
    [openAgentSession, reviewSessionId]
  );
  const dockedApproval = useMemo(
    () =>
      approval ? (
        <ApprovalOpenSessionContext.Provider value={openApprovalSession}>
          {approval}
        </ApprovalOpenSessionContext.Provider>
      ) : null,
    [approval, openApprovalSession]
  );
  // Keep the entry gate until the module and its authoritative read
  // are ready, but do not let Suspense's reveal throttle hold an
  // already loaded segment (and the entire transcript) for 300ms.
  const files = useMemo(
    () =>
      TurnReviewBar ? (
        <TurnReviewBar
          variant="segment"
          items={reviewItems}
          active={reviewActive}
          busy={reviewBusy}
          sessionId={reviewSessionId}
          cwd={reviewCwd}
          onOpenChanges={openChanges}
          onOpenChangeFile={openChangeFile}
        />
      ) : (
        <IslandSegmentPending kind="files" holdEntry />
      ),
    [TurnReviewBar, reviewItems, reviewActive, reviewBusy, reviewSessionId, reviewCwd, openChanges, openChangeFile]
  );
  const view = useComposerView({ ...surface, draft: showProjectSelector, phone: usePhoneSurfaceMarked() });
  const besidePanel = hiddenInPanel !== null;
  // What the island has beside the panel, and what the user put in the field or under it that the panel does not show.
  const goalInIsland = !besidePanel || (hiddenInPanel.includes('goal') && !inLine(view, 'goal'));
  const shellsInIsland = !besidePanel || (hiddenInPanel.includes('shells') && !inLine(view, 'shells'));
  const has = (id: string) => !besidePanel || inLine(view, id);
  const goalHere = goalInIsland || has('goal');
  // The island's resting height is remembered under this address: what it has beside the panel
  // rests apart from the whole, and with nothing for it to have it remembers none.
  let islandAddress = showProjectSelector ? NEW_TASK_ISLAND : reviewSessionId;
  if (besidePanel) islandAddress = '';
  if (besidePanel && reviewSessionId && (goalInIsland || shellsInIsland)) {
    islandAddress = `${reviewSessionId}#${goalInIsland ? 'goal' : ''}${shellsInIsland ? 'shells' : ''}`;
  }
  const goalShows = has('goal') ? 'all' : 'unfinished';
  const goal = useMemo(
    () => (
      <SessionGoalHost submissionId={goalSubmissionId} shows={goalShows}>
        {goalIsland}
      </SessionGoalHost>
    ),
    [goalSubmissionId, goalIsland, goalShows]
  );
  const onBranchFlash = useCallback(
    (flash: ComposerIslandFlash, owner: string) => setWorktreeFlash({ sessionId: owner, flash }),
    []
  );
  const branch = useCallback(
    (locked: boolean) => (
      <BranchIslandSegment
        sessionId={sessionId}
        workspace={workspace}
        projectPath={reviewCwd}
        locked={locked}
        onViewChanges={openChanges}
        onFlash={onBranchFlash}
      />
    ),
    [sessionId, workspace, reviewCwd, openChanges, onBranchFlash]
  );
  const gitCwd = workspace?.cwd || reviewCwd;
  const gitBranch = checkedOutBranch(workspace);
  const git = useMemo(
    () => <IslandGitSegment sessionId={sessionId} cwd={gitCwd} branch={gitBranch} onViewChanges={openChanges} />,
    [sessionId, gitCwd, gitBranch, openChanges]
  );

  // The route names a session whose first lane snapshot has not arrived
  // (a reload, a session opening): no island yet, so it mounts once, whole
  // (branch segment included), instead of empty and then growing.
  const awaitingLane = Boolean(reviewSessionId) && !sessionId;
  // The island this dock carried last, by its address: across a switch, the
  // incoming island reserves that island's resting height when its own
  // session has none remembered (see ComposerIsland carriedHeight).
  const lastIsland = useRef('');
  // Beside the session panel the island stays only for what the panel does not
  // show (hiddenInPanel), a live approval card, a waiting quota resume (its
  // cancel), and an approval's result notice while it shows.
  const flashShowing = useFlashShowing(islandFlash);
  const islandCarries =
    goalInIsland || shellsInIsland || Boolean(dockedApproval) || Boolean(quotaResume) || flashShowing;
  // With nothing of its own beside the panel, the island stays mounted with nothing in it (no box): a card docking,
  // answered and its slot closing then change the dock's height through the slot's motion and grace, not by the island
  // mounting and unmounting under the transcript's tail.
  // A new task's holds what the user's layout puts there; in the phone's own look it has the pickers' line instead.
  const islandMounted = !awaitingLane && !(showProjectSelector && view.look !== null);
  const islandShown = islandMounted && islandCarries && Boolean(islandAddress);
  useLayoutEffect(() => {
    if (islandShown) lastIsland.current = islandAddress;
  });
  const surfaceActive = useSurfaceActive();
  const islandCollapsed = useRef(false);
  const onIslandCloseSnap = useCallback(() => {
    islandCollapsed.current = true;
  }, []);
  // Run after ComposerIsland and Composer layout effects so the inset reflects both snapped heights.
  // biome-ignore lint/correctness/useExhaustiveDependencies: goalSubmissionId is the commit trigger that may snap-close the island
  useLayoutEffect(() => {
    if (!islandCollapsed.current) return;
    islandCollapsed.current = false;
    if (surfaceActive) syncTranscriptWidths({ dockInset: true });
  }, [goalSubmissionId, surfaceActive]);
  const carrying = Boolean(lastIsland.current) && lastIsland.current !== islandAddress;
  const carriedHeight = carrying ? (rememberedSlotHeight(lastIsland.current) ?? 0) : 0;
  // While the lane is awaited, the slot keeps the height that island will
  // reserve at mount: dropping the slot for the wait lifted the composer by
  // the pill's height and set it back down once the lane landed.
  const awaitingSlotHeight =
    awaitingLane && !showProjectSelector && islandAddress ? (rememberedSlotHeight(islandAddress) ?? carriedHeight) : 0;

  // The git segments are a session's own: a new task's branch is its picker.
  const gitHas = (id: string) => !agentMode && !showProjectSelector && has(id);
  const region = (
    <div className="composer-region">
      {islandMounted && (
        <ComposerIsland
          // One island per session whatever the panel's place: a docked card, its typed fields included, survives it.
          key={reviewSessionId}
          surface={surface}
          routeSessionId={islandAddress}
          // Hidden or with no work to show, it reads no jobs.
          sessionId={shellsInIsland || has('shells') || has('agents') ? sessionId : ''}
          runningShellsOnly={besidePanel}
          onOpenAgentSession={openAgentSession}
          goal={goalHere ? goal : undefined}
          files={gitHas('files') ? files : undefined}
          workBusy={reviewBusy || pendingInput}
          branch={gitHas('branch') ? branch : undefined}
          git={gitHas('git') ? git : undefined}
          approval={dockedApproval}
          flash={islandFlash ?? (sessionId && worktreeFlash?.sessionId === sessionId ? worktreeFlash.flash : null)}
          quotaResume={quotaResume}
          carriedHeight={carriedHeight}
          closeSnapKey={goalHere ? goalSubmissionId : ''}
          onCloseSnap={onIslandCloseSnap}
        />
      )}
      {awaitingSlotHeight > 0 && (
        <div
          className="composer-island-slot"
          data-presence="grace"
          aria-hidden="true"
          style={{ '--island-slot-height': `${awaitingSlotHeight}px` } as CSSProperties}
        />
      )}
      {!showProjectSelector && (
        <ComposerTray scope={reviewSessionId}>
          {damage ?? (quotaCard ? <ComposerQuotaCard card={quotaCard} /> : null)}
          {commandInput}
        </ComposerTray>
      )}
      {children}
    </div>
  );
  return (
    <ComposerItemSlots>
      <ComposerIslandTabs
        scope={reviewSessionId}
        offered={islandMounted || awaitingLane}
        question={question}
        card={Boolean(approval)}
      >
        {region}
      </ComposerIslandTabs>
    </ComposerItemSlots>
  );
}
