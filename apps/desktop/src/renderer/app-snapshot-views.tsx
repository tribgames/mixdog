import React, {
  memo,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { deferredModule, useDeferredModule } from './deferred-module';
import { InitialSurface } from './InitialSurface';
import { useMobileRemoteSurface } from './mobile-surface';

import { beginBootSurface, reportBootSurfaceReady, reportBootSurfaceStage } from './boot-metrics';
import { Conversation } from './Conversation';
import {
  contextSlice,
  desktopConversationShellSnapshotsEqual,
  desktopDockSnapshotsEqual,
  goalIslandSlice,
  liveAssistantItem,
  paneConversationView,
  usageSlice,
  usePaneSlice,
  usePaneSpinner,
  type ConversationView,
  type DesktopSnapshotStore,
} from './desktop-snapshot-store';
import { EMPTY_SNAPSHOT, type Snapshot } from './desktop-types';
import { todoPresent } from './session-goal-presentation';
import { GoalIslandShowsContext } from './session-goal-submission';
import { draftModelSelectionFromSnapshot } from './draft-pane-prefs-store';
import { focusedDraftModelSelection } from './use-focused-draft-route';
import { createSurfaceHoldSignal, PaneSurfaceCover } from './PaneSurfaceGate';
import { DesktopLoadingSurface } from './RendererRecovery';
import { SessionUnavailableCover } from './session-unavailable-cover';
import { usePanePresentation } from './pane-presentation';
import { defaultSessionLaneStore, useSessionLane, useSessionLaneSelector } from './session-lane-store';
import { useSessionLaneRead } from './use-session-lane-read';
import { useReturnHold } from './conversation-return-hold';
import { useSessionWork } from './session-work';
import { atWork, useSessionCost } from './session-ledger-cost';
import { useSessionEntryTrace } from './use-session-entry-trace';
import { requestSessionRead } from './session-read-request';
import { useSurfaceActive } from './surface-activity';
export { requestSessionRead } from './session-read-request';
import { t } from './i18n';
import {
  conversationCoverBasis,
  conversationCoverIdentity,
  conversationDraftPromotion,
  conversationSwitchPaintGate,
  nextConversationCoverId,
  conversationPresentedSessionId,
  nextConversationOriginSessionId,
} from './first-submit-stability';
import { contextMetrics, ContextUsageIndicator } from './transcript-status';
import { agentIdOfHomeSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import { roomIdOfSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import { ComposerRoutineReadout } from './composer-routine-readout';
import { ComposerUsageReadout, sameLiveSample } from './composer-usage-readout';
import {
  ContextPrefetchOwnerContext,
  contextRouteKey,
  hasDrawableContextStatus,
  prefetchContextStatus,
  recordContextPrefetchOwnerReading,
  useEffectiveCompactEpoch,
} from './session-rail-info';
import { useHiddenSessionRailSections } from './session-rail-folds';
import { useSessionRailOpen } from './session-rail-layout';
import { TranscriptAssistantRow, type TranscriptAssistantRowProps } from './TranscriptAssistantRow';

/** The Search / Source Control / Pull Requests / Bots dock chunk. Once loaded
 *  it renders synchronously (a React.lazy wrapper suspends once per mount even
 *  for a resolved import, which painted a placeholder frame on every first open). */
export const utilityDockModule = deferredModule(() => import('./UtilityDock'));
export function preloadUtilityDock(): Promise<unknown> {
  return utilityDockModule.load();
}
export async function prewarmUtilityDockGitState(projectPath: string): Promise<void> {
  const module = await utilityDockModule.load();
  await module.prewarmUtilityDockGitState(projectPath);
}

export const selectDesktopSnapshot = (snapshot: Snapshot) => snapshot;

export function useDesktopSnapshotSelector<T>(
  store: DesktopSnapshotStore,
  selector: (snapshot: Snapshot) => T,
  isEqual: (left: T, right: T) => boolean = Object.is,
  enabled = true
): T {
  const cached = useRef<{ value: T; enabled: boolean } | null>(null);
  // Disabled, the selection is read from the empty snapshot, never compared with a live one: the last live snapshot is
  // not kept for a later enable, which reads the store anew.
  const getSelection = useCallback(() => {
    const next = selector(enabled ? store.getSnapshot() : EMPTY_SNAPSHOT);
    const previous = cached.current;
    if (previous?.enabled === enabled && isEqual(previous.value, next)) return previous.value;
    cached.current = { value: next, enabled };
    return next;
  }, [enabled, isEqual, selector, store]);
  const subscribe = useCallback(
    (listener: () => void) => (enabled ? store.subscribe(listener) : () => {}),
    [enabled, store]
  );
  return useSyncExternalStore(subscribe, getSelection, getSelection);
}

type DraftConversationProps = Omit<
  React.ComponentProps<typeof Conversation>,
  'snapshot' | 'routeSnapshot' | 'transcriptPending'
>;

/** The loading spinner's delay (18-surface-states.css): a switch not presentable by then shows its loading state. */
const PANE_SWITCH_COVER_DELAY_MS = 400;

const subscribeLaneLiveness = (listener: () => void): (() => void) =>
  defaultSessionLaneStore.subscribeApprovals(listener);

type PaneLaneProps = {
  sessionId: string;
  hidden: boolean;
};

export const PaneAssistantRow = memo(function PaneAssistantRow({
  sessionId,
  hidden,
  ...props
}: PaneLaneProps & TranscriptAssistantRowProps) {
  const itemId = props.item.id;
  const selectLiveItem = useCallback((snapshot: Snapshot | null) => liveAssistantItem(snapshot, itemId), [itemId]);
  const liveActive = props.live && !hidden && Boolean(sessionId);
  // The conversation's find reads the same item (ConversationFindBar.tsx).
  const incoming = useSessionLaneSelector(
    liveActive ? sessionId : '',
    selectLiveItem,
    defaultSessionLaneStore,
    Object.is,
    liveActive
  );
  const latest = useRef(props.item);
  if (!props.live || latest.current.id !== itemId) latest.current = props.item;
  if (liveActive && incoming && incoming.id === itemId) latest.current = incoming;
  // A lane may clear its tail before the shell publishes the settled row.
  // Retain its last body instead of unmounting it during that handoff.
  return <TranscriptAssistantRow {...props} item={props.live ? latest.current : props.item} />;
});

export const DraftConversation = memo(function DraftConversation(props: DraftConversationProps) {
  return <Conversation snapshot={EMPTY_SNAPSHOT} routeSnapshot={EMPTY_SNAPSHOT} {...props} reviewActive />;
});

// Every split-pane chat keeps ONE Conversation instance mounted for its whole
// lifetime. Focus changes input routing only; every established session reads
// its own lane and a draft reads only its local draft props.
type PaneConversationProps = Omit<
  React.ComponentProps<typeof Conversation>,
  'snapshot' | 'routeSnapshot' | 'renderAssistantRow' | 'transcriptPending'
> & {
  focused: boolean;
  sessionId: string;
  hidden: boolean;
  reconcileOnMount?: boolean;
  /** The session's last snapshot, kept by its viewer after the live lane
   *  went away (a side-panel sub-agent that ended): shown in place of the
   *  shared store, which is neither read nor written for it. */
  heldSnapshot?: ReturnType<typeof useSessionLane> | null;
};

/** The transcript list mounts one frame after the shell on a phone entering a
 *  session it holds no lane for; true while it is held back. */
function useTranscriptListGate(sessionId: string, holdsList: boolean): boolean {
  const [listGate, setListGate] = useState({ sessionId, mounted: !holdsList });
  let currentListGate = listGate;
  if (listGate.sessionId !== sessionId) {
    currentListGate = { sessionId, mounted: !holdsList };
    setListGate(currentListGate);
  }
  const listHeld = !currentListGate.mounted;
  useEffect(() => {
    if (!listHeld) return undefined;
    const frame = window.requestAnimationFrame(() =>
      setListGate((state) => (state.sessionId === sessionId ? { ...state, mounted: true } : state))
    );
    return () => window.cancelAnimationFrame(frame);
  }, [listHeld, sessionId]);
  return listHeld;
}

/** Chromium may discard the raster of a layout-retained Markdown subtree while
 *  New Task is visible: the New Task watermark stays over a warm session for one
 *  rAF while its rows paint underneath. */
function useWarmDraftHandoff(bootKey: string, surfaceReady: boolean): boolean {
  const [presentedPaintKey, setPresentedPaintKey] = useState(bootKey);
  const paintKeyChanged = presentedPaintKey !== bootKey;
  const warmDraftHandoff =
    surfaceReady && paintKeyChanged && presentedPaintKey === 'new-task' && bootKey !== 'new-task';
  useLayoutEffect(() => {
    if (!paintKeyChanged) return undefined;
    if (!warmDraftHandoff) {
      setPresentedPaintKey(bootKey);
      return undefined;
    }
    const frame = window.requestAnimationFrame(() => setPresentedPaintKey(bootKey));
    return () => window.cancelAnimationFrame(frame);
  }, [bootKey, paintKeyChanged, warmDraftHandoff]);
  beginBootSurface('conversation', bootKey);
  useEffect(() => {
    if (!surfaceReady) return;
    reportBootSurfaceStage('conversation', bootKey, 'data');
    reportBootSurfaceReady('conversation', bootKey);
  }, [bootKey, surfaceReady]);
  return warmDraftHandoff;
}

const CONTEXT_PREFETCH_STATS_FIELDS = [
  'currentContextTokens',
  'currentEstimatedContextTokens',
  'currentContextSource',
  'currentContextUpdatedAt',
] as const;

function selectPreparingContextMeasurement(snapshot: Snapshot | null): Snapshot | null {
  if (!snapshot) return null;
  const rawStats =
    snapshot.stats && typeof snapshot.stats === 'object' ? (snapshot.stats as Record<string, unknown>) : null;
  let stats: Record<string, unknown> | undefined;
  if (rawStats) {
    for (const field of CONTEXT_PREFETCH_STATS_FIELDS) {
      if (Object.hasOwn(rawStats, field)) {
        stats ??= {};
        stats[field] = rawStats[field];
      }
    }
  }
  return {
    sessionId: snapshot.sessionId,
    contextTokens: snapshot.contextTokens,
    usedTokens: snapshot.usedTokens,
    fallbackUsedTokens: snapshot.fallbackUsedTokens,
    autoCompactTokenLimit: snapshot.autoCompactTokenLimit,
    displayContextWindow: snapshot.displayContextWindow,
    contextWindow: snapshot.contextWindow,
    rawContextWindow: snapshot.rawContextWindow,
    provider: snapshot.provider,
    model: snapshot.model,
    sessionProvider: snapshot.sessionProvider,
    sessionModel: snapshot.sessionModel,
    ...(stats ? { stats } : {}),
  };
}

function samePreparingContextMeasurement(left: Snapshot | null, right: Snapshot | null): boolean {
  if (left === right) return true;
  if (!left || !right) return false;
  if (
    left.sessionId !== right.sessionId ||
    left.contextTokens !== right.contextTokens ||
    left.usedTokens !== right.usedTokens ||
    left.fallbackUsedTokens !== right.fallbackUsedTokens ||
    left.autoCompactTokenLimit !== right.autoCompactTokenLimit ||
    left.displayContextWindow !== right.displayContextWindow ||
    left.contextWindow !== right.contextWindow ||
    left.rawContextWindow !== right.rawContextWindow ||
    left.provider !== right.provider ||
    left.model !== right.model ||
    left.sessionProvider !== right.sessionProvider ||
    left.sessionModel !== right.sessionModel
  ) {
    return false;
  }
  const a = left.stats && typeof left.stats === 'object' ? (left.stats as Record<string, unknown>) : null;
  const b = right.stats && typeof right.stats === 'object' ? (right.stats as Record<string, unknown>) : null;
  if (!a && !b) return true;
  if (!a || !b) return false;
  for (const field of CONTEXT_PREFETCH_STATS_FIELDS) {
    if (Object.hasOwn(a, field) !== Object.hasOwn(b, field) || a[field] !== b[field]) return false;
  }
  return true;
}

/** Prefetches the side panel's Context breakdown for the session the conversation it wraps shows, and names the object
 *  that owns those prefetches. It hears the session's context reading itself: the conversation is not drawn again for it. */
function PaneContextPrefetch({
  sessionId,
  hidden,
  held,
  lane,
  live,
  presentedFresh,
  preparing,
  paneLeafId,
  surfaceVisible,
  mobileSurface,
  children,
}: {
  sessionId: string;
  hidden: boolean;
  /** The conversation shows a held snapshot (`lane` is its reading), not the live lane. */
  held: boolean;
  /** The context reading of the lane the conversation shows. */
  lane: Snapshot | null;
  live: boolean;
  presentedFresh: boolean;
  preparing: boolean;
  paneLeafId: string;
  surfaceVisible: boolean;
  mobileSurface: boolean;
  children: React.ReactNode;
}) {
  const railOpen = useSessionRailOpen(paneLeafId);
  const contextShown = !useHiddenSessionRailSections().includes('context');
  const wantsContextPrefetch =
    !hidden &&
    !held &&
    surfaceVisible &&
    !mobileSurface &&
    railOpen &&
    contextShown &&
    Boolean(sessionId) &&
    !roomIdOfSession(sessionId);
  const preparingContextLane = useSessionLaneSelector(
    sessionId,
    selectPreparingContextMeasurement,
    defaultSessionLaneStore,
    samePreparingContextMeasurement,
    presentedFresh && wantsContextPrefetch && !held
  );
  const contextLane = held
    ? lane
    : presentedFresh
      ? live
        ? preparingContextLane
        : null
      : ((sessionId ? defaultSessionLaneStore.get(sessionId) : null) ?? preparingContextLane ?? lane);
  const laneContext = contextLane && wantsContextPrefetch ? contextMetrics(contextLane) : null;
  const laneRouteKey = contextLane
    ? contextRouteKey(
        contextLane.sessionProvider ?? contextLane.provider,
        contextLane.sessionModel ?? contextLane.model
      )
    : '';
  const laneCompactEpoch = useEffectiveCompactEpoch(wantsContextPrefetch ? sessionId : '');
  const laneReading = laneContext && laneContext.limit > 0 ? laneContext.used : undefined;
  const laneSource = laneContext?.source;
  const laneUpdatedAt = laneContext?.updatedAt ?? null;
  const targetedPrefetchKey =
    wantsContextPrefetch && laneReading !== undefined
      ? `${sessionId}\0${laneReading ?? 'null'}\0${laneSource ?? ''}\0${laneUpdatedAt ?? ''}\0${laneRouteKey}\0${laneCompactEpoch ?? ''}`
      : '';
  const prefetchOwnerRef = useRef<object>({});
  recordContextPrefetchOwnerReading(
    prefetchOwnerRef.current,
    sessionId,
    wantsContextPrefetch ? laneReading : undefined
  );
  const armedTargetedKeyRef = useRef('');
  if (!targetedPrefetchKey) armedTargetedKeyRef.current = '';
  else if (
    preparing &&
    !hasDrawableContextStatus(sessionId, laneReading, {
      source: laneSource,
      updatedAt: laneUpdatedAt,
      routeKey: laneRouteKey,
      compactEpoch: laneCompactEpoch,
      owner: prefetchOwnerRef.current,
    })
  ) {
    armedTargetedKeyRef.current = targetedPrefetchKey;
  }
  const runTargetedPrefetch = Boolean(targetedPrefetchKey && armedTargetedKeyRef.current === targetedPrefetchKey);
  // Start a targeted prefetch first when the lane is already known so it carries the full
  // measurement, route, and epoch identity; the untargeted entry effect below shares a
  // same-owner targeted prefetch or warms cold sessions whose lane has not arrived yet.
  useLayoutEffect(() => {
    if (!runTargetedPrefetch || laneReading === undefined) return undefined;
    return prefetchContextStatus(sessionId, laneReading, {
      source: laneSource,
      updatedAt: laneUpdatedAt,
      routeKey: laneRouteKey,
      compactEpoch: laneCompactEpoch,
      owner: prefetchOwnerRef.current,
    });
  }, [runTargetedPrefetch, sessionId, laneReading, laneRouteKey, laneCompactEpoch, laneSource, laneUpdatedAt]);
  useLayoutEffect(() => {
    if (!wantsContextPrefetch) return undefined;
    return prefetchContextStatus(sessionId, undefined, { owner: prefetchOwnerRef.current });
  }, [wantsContextPrefetch, sessionId]);
  return (
    <ContextPrefetchOwnerContext.Provider value={prefetchOwnerRef.current}>
      {children}
    </ContextPrefetchOwnerContext.Provider>
  );
}

/** Counts the times the conversation came out from behind another: what it caught up with in that commit stands at once,
 *  as a restore's does (`restoreRevision`). */
function useCatchUps(): number {
  const active = useSurfaceActive();
  const [state, setState] = useState({ active, count: 0 });
  if (state.active !== active) setState({ active, count: active ? state.count + 1 : state.count });
  return state.count;
}

/** Keeps the current visit's shown lane outside PaneConversation's closure context so long-lived callbacks
 *  (onEntryRevealed, presentation effects) cannot pin an outgoing snapshot after a cold handoff. */
function useShownPaneLane(
  sessionId: string,
  visit: number,
  liveLane: Snapshot | null,
  heldSnapshot: Snapshot | null,
  presentedFresh: boolean,
  live: boolean
): Snapshot | null {
  const entryKey = `${sessionId}\n${visit}`;
  const shownLaneRef = useRef<{ entry: string; lane: Snapshot } | null>(null);
  const shownLane = shownLaneRef.current?.entry === entryKey ? shownLaneRef.current.lane : null;
  // What the phone stored of its last view is shown for want of the current state, marked so by the connection's own line.
  const awaitsLive = presentedFresh && !live && !liveLane?.transcriptStored;
  const lane = heldSnapshot ?? (awaitsLive && !shownLane ? null : (liveLane ?? shownLane));
  useLayoutEffect(() => {
    shownLaneRef.current = lane && !heldSnapshot && sessionId ? { entry: entryKey, lane } : null;
  }, [entryKey, heldSnapshot, lane, sessionId]);
  return lane;
}

/** Isolates the memoized route snapshot from PaneConversation's closure context for the same reason. */
function usePresentedRouteSnapshot(laneView: ConversationView, presentedSessionId: string): ConversationView {
  return useMemo(
    () =>
      laneView === EMPTY_SNAPSHOT || laneView.sessionId === presentedSessionId
        ? laneView
        : { ...laneView, sessionId: presentedSessionId },
    [laneView, presentedSessionId]
  );
}

export const PaneConversation = memo(function PaneConversation({
  focused,
  sessionId,
  hidden,
  reconcileOnMount = true,
  draftMode = false,
  onInheritSession,
  heldSnapshot = null,
  ...props
}: PaneConversationProps) {
  const liveLane = useSessionLane(
    sessionId,
    defaultSessionLaneStore,
    desktopConversationShellSnapshotsEqual,
    !hidden && !heldSnapshot
  );
  // The transcript's rows keep what the page left until its return is ready (conversation-return-hold.ts); the store,
  // the composer and every control read the live lane.
  const returnHold = useReturnHold(heldSnapshot ? '' : sessionId, liveLane);
  const catchUps = useCatchUps();
  const presentation = usePanePresentation();
  // The visit this conversation took its pane in by a switch (below): presented over the session's current state.
  const [coveredVisit, setCoveredVisit] = useState(-1);
  const presentedFresh = presentation.preparing || coveredVisit === presentation.visit;
  const live = useSyncExternalStore(
    subscribeLaneLiveness,
    () => sessionId !== '' && defaultSessionLaneStore.liveSessionIds().has(sessionId)
  );
  // A conversation being prepared (behind the one its pane still shows, or under the side dock's cover) is presented
  // over the session's current state only: a lane kept from before the session was let go is what it showed then, and
  // is not shown as now. Once this visit has shown the session's lane, losing liveness (a snapshot-less update, the
  // store cleared on a reconnect) leaves what it shows as it is until a newer frame comes: the cover is the entry's.
  const lane = useShownPaneLane(sessionId, presentation.visit, liveLane, heldSnapshot, presentedFresh, live);
  const hasLane = lane !== null && lane.transcriptPreview !== true;
  const { readUnavailable, retryRead, reportRetry } = useSessionLaneRead({
    sessionId,
    visit: presentation.visit,
    hasLane,
    hidden,
    reconcileOnMount,
    read: requestSessionRead,
  });
  const mobileSurface = useMobileRemoteSurface();
  const holdsList = mobileSurface && !presentation.preparing && !hidden && sessionId !== '' && lane === null;
  const listHeld = useTranscriptListGate(sessionId, holdsList);
  const coverIdRef = useRef(sessionId || 'draft');
  const originSessionRef = useRef(sessionId || '');
  // Armed by this draft's own submit; only that submit promotes the draft.
  const submittedDraftId = useRef('');
  const draftSubmit = props.submit;
  const submit = useCallback<typeof draftSubmit>(
    async (content, options) => {
      if (!sessionId) {
        submittedDraftId.current = props.draftId || 'default';
        presentation.keep();
      }
      try {
        return await draftSubmit(content, options);
      } catch (error) {
        if (!sessionId) submittedDraftId.current = '';
        throw error;
      }
    },
    [draftSubmit, presentation, sessionId, props.draftId]
  );
  const draftPromotion = conversationDraftPromotion(
    Boolean(submittedDraftId.current),
    originSessionRef.current,
    sessionId
  );
  const coverBasis = conversationCoverBasis(coverIdRef.current, sessionId, draftPromotion);
  const laneReady = hidden || !sessionId || lane !== null;
  const { coverKey, promotingFromDraft } = conversationCoverIdentity(coverBasis, sessionId, laneReady);
  useLayoutEffect(() => {
    if (!sessionId) submittedDraftId.current = '';
  }, [sessionId]);
  useLayoutEffect(() => {
    originSessionRef.current = nextConversationOriginSessionId(originSessionRef.current, sessionId);
    if (sessionId && originSessionRef.current !== sessionId) submittedDraftId.current = '';
    coverIdRef.current = nextConversationCoverId(coverIdRef.current, sessionId, laneReady, draftPromotion);
  }, [draftPromotion, laneReady, sessionId]);
  // A first-prompt promotion already painted this conversation as New Task.
  // Changing the cover key (or waiting on a one-frame-late lane) replayed
  // "Loading conversation…" over the live composer.
  const contentReady = hidden || !sessionId || promotingFromDraft || lane !== null;
  const incomingPaintId = sessionId || 'draft';
  const switchArrivalRef = useRef({
    id: incomingPaintId,
    ready: contentReady,
  });
  if (switchArrivalRef.current.id !== incomingPaintId) {
    switchArrivalRef.current = {
      id: incomingPaintId,
      ready: contentReady,
    };
  }
  const [heldPaintId, setHeldPaintId] = useState(incomingPaintId);
  const presentedSessionId = conversationPresentedSessionId(heldPaintId === 'draft' ? '' : heldPaintId, sessionId, {
    hidden,
    promotingFromDraft,
    incomingReady: contentReady,
  });
  const presentedLane = useSessionLane(
    presentedSessionId,
    defaultSessionLaneStore,
    desktopConversationShellSnapshotsEqual,
    !hidden && presentedSessionId !== sessionId
  );
  const presentedLaneSnapshot = presentedSessionId === sessionId ? lane : presentedLane;
  const laneView =
    presentedSessionId && presentedLaneSnapshot ? paneConversationView(presentedLaneSnapshot) : EMPTY_SNAPSHOT;
  // The conversation is addressed as the session whose lane the pane reads, whatever the frame calls itself: its entry
  // is told under that name, which is the one the cover waits for.
  const routeSnapshot = usePresentedRouteSnapshot(laneView, presentedSessionId);
  const paneSnapshot = hidden ? EMPTY_SNAPSHOT : routeSnapshot;
  const rowsHeld = returnHold.held && !hidden && presentedSessionId === sessionId;
  const transcriptSnapshot = rowsHeld && returnHold.lane ? paneConversationView(returnHold.lane) : undefined;
  const sessionWork = useSessionWork(presentedSessionId, { hidden, held: rowsHeld, own: heldSnapshot });
  const paintGate = conversationSwitchPaintGate(heldPaintId, incomingPaintId, {
    hidden,
    promotingFromDraft,
    contentReady,
    preparedBeforeSwitch: switchArrivalRef.current.ready,
  });
  useLayoutEffect(() => {
    if (paintGate.adoptNow) {
      if (heldPaintId !== incomingPaintId) setHeldPaintId(incomingPaintId);
      return undefined;
    }
    if (!contentReady) return undefined;
    const frame = window.requestAnimationFrame(() => setHeldPaintId(incomingPaintId));
    return () => window.cancelAnimationFrame(frame);
  }, [contentReady, heldPaintId, incomingPaintId, paintGate.adoptNow]);
  // Entered per visit: each time the pane puts the conversation up, its rows are revealed anew.
  const [enteredSessions, setEnteredSessions] = useState<ReadonlySet<string>>(() => new Set());
  const { visit } = presentation;
  // An entry that failed (the timeline waited past a read's bound with no read out): the pane offers Retry, as for a read,
  // for as long as the conversation stays covered for it (not entered yet, or its rows hidden by their reveal again);
  // shown, it is waited on anew if hidden again. Each Retry reads the session again and is an attempt of its own.
  const [entryAttempt, setEntryAttempt] = useState(0);
  const [stalledEntry, setStalledEntry] = useState('');
  const onEntryStalled = useCallback(
    (sessionKey: string) => setStalledEntry(`${sessionKey}\n${visit}\n${entryAttempt}`),
    [visit, entryAttempt]
  );
  // The presentation this conversation said was ready: once for each time it is put up.
  const readied = useRef<typeof presentation | null>(null);
  const takePane = useCallback((ready: typeof presentation) => {
    if (!ready.preparing || readied.current === ready) return;
    readied.current = ready;
    setCoveredVisit(ready.visit);
    ready.ready();
  }, []);
  /** The presentation that waits for nothing but its entry. */
  const awaitsEntry = useRef<typeof presentation | null>(null);
  const onEntryRevealed = useCallback(
    (sessionKey: string) => {
      const entry = `${sessionKey}\n${visit}`;
      if (awaitsEntry.current) takePane(awaitsEntry.current);
      setStalledEntry('');
      // Within one visit a session shown before stays entered: a conversation that changes session in place is not
      // covered again.
      setEnteredSessions((current) =>
        current.has(entry) ? current : new Set([...current].filter((kept) => kept.endsWith(`\n${visit}`))).add(entry)
      );
    },
    [visit, takePane]
  );
  const entryPending =
    !hidden && Boolean(sessionId) && !promotingFromDraft && !enteredSessions.has(`${sessionId}\n${visit}`);
  const [transcriptHidden] = useState(createSurfaceHoldSignal);
  // An entry that is pending says it already.
  const hiddenAgain = () => !entryPending && transcriptHidden.get();
  const revealHidden = useSyncExternalStore(transcriptHidden.subscribe, hiddenAgain, hiddenAgain);
  const entryStalled = (entryPending || revealHidden) && stalledEntry === `${sessionId}\n${visit}\n${entryAttempt}`;
  const surfaceReady = paintGate.reveal && !entryPending && !listHeld;
  const showingIncoming = presentedSessionId === sessionId;
  awaitsEntry.current = paintGate.reveal && !listHeld && lane !== null && showingIncoming ? presentation : null;
  const timelinePending = showingIncoming && !promotingFromDraft && Boolean(sessionId && !hidden && lane === null);
  const bootKey = sessionId || 'new-task';
  const warmDraftHandoff = useWarmDraftHandoff(bootKey, surfaceReady);
  const contextIndicator = useMemo(
    () => (
      <PaneContextIndicator
        sessionId={presentedSessionId}
        hidden={hidden}
        onViewDetails={() => props.onOpenCommandSurface('context')}
      />
    ),
    [hidden, presentedSessionId, props.onOpenCommandSurface]
  );
  const usageReadout = useMemo(
    () => (
      <PaneUsageReadout
        sessionId={presentedSessionId}
        hidden={hidden}
        onOpenUsage={() => props.onOpenCommandSurface('stats')}
      />
    ),
    [hidden, presentedSessionId, props.onOpenCommandSurface]
  );
  // The cover covers the transcript viewport only (phone and wide pane alike),
  // so the composer dock never disappears under a session switch.
  // The cover, the Goal island and the assistant row renderer keep their
  // identities between the conversation's own commits (a session switch is
  // several), so the transcript and the memoised island skip those renders.
  const coverHold = hidden ? undefined : transcriptHidden;
  // Each visit is covered until it is ready, as a fresh mount is: the side dock's has no conversation behind it.
  const surfaceCover = useMemo(
    () => (
      <PaneSurfaceCover
        ready={surfaceReady}
        label={t('Loading conversation…')}
        transitionKey={`${coverKey}\n${visit}`}
        holdSignal={coverHold}
        revealOnReady
      />
    ),
    [surfaceReady, coverKey, visit, coverHold]
  );
  const goalIsland = useMemo(
    () => <PaneGoalIsland sessionId={presentedSessionId} hidden={hidden} />,
    [presentedSessionId, hidden]
  );
  const renderAssistantRow = useCallback(
    (row: TranscriptAssistantRowProps) => (
      <PaneAssistantRow {...row} sessionId={sessionId} hidden={hidden || rowsHeld} />
    ),
    [sessionId, hidden, rowsHeld]
  );
  // A lane the core ended is known gone as it ends: the pane says so without waiting out a read of it.
  const ended = useSyncExternalStore(
    subscribeLaneLiveness,
    () => sessionId !== '' && defaultSessionLaneStore.sessionEnded(sessionId)
  );
  const unavailable = (readUnavailable || ended || entryStalled) && !hidden;
  useSessionEntryTrace(
    hidden || mobileSurface || heldSnapshot || promotingFromDraft ? '' : sessionId,
    visit,
    presentation.preparing,
    hasLane,
    surfaceReady && showingIncoming && hasLane && !revealHidden,
    unavailable
  );
  const retry = () => {
    reportRetry();
    if (!entryStalled) return retryRead();
    setEntryAttempt((attempt) => attempt + 1);
    void requestSessionRead(sessionId, { retry: true });
  };
  const lanePending = !contentReady && !unavailable && !mobileSurface;
  // What the pane can hand over to: a draft, a session shown where it rests (its rows revealed at their final boxes, its
  // reader placed, its dock laid out), or the notice that it cannot be read. The phone hands over at once: its list is
  // held under the cover until the lane lands (`holdsList`).
  const presentable =
    hidden || !sessionId || unavailable || mobileSurface || (surfaceReady && lane !== null && showingIncoming);
  // A switch that is not presentable by the spinner's delay hands over to its loading state: the pane leaves the
  // conversation it showed (kept unpainted) and shows the one it switches to under its covers, its composer usable once
  // its lane is in hand. Never both: the conversation being prepared stays unpainted until it takes the pane.
  const [delayedPresentation, setDelayedPresentation] = useState<typeof presentation | null>(null);
  useEffect(() => {
    if (!presentation.preparing || presentable) return undefined;
    const timer = window.setTimeout(() => setDelayedPresentation(presentation), PANE_SWITCH_COVER_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [presentation, presentable]);
  const handsOver = presentable || delayedPresentation === presentation;
  // The conversation a pane switches to takes the pane in the commit it can be shown where it rests; until then (or the
  // spinner's delay) the pane keeps the conversation it shows, and the one it switches to is laid out unpainted behind
  // it. The side panel's Context breakdown is not waited for.
  useLayoutEffect(() => {
    if (handsOver) takePane(presentation);
  }, [presentation, handsOver, takePane]);
  return (
    <PaneContextPrefetch
      sessionId={sessionId}
      hidden={hidden}
      held={Boolean(heldSnapshot)}
      lane={selectPreparingContextMeasurement(lane)}
      live={live}
      presentedFresh={presentedFresh}
      preparing={presentation.preparing}
      paneLeafId={props.paneLeafId ?? ''}
      surfaceVisible={props.surfaceVisible !== false}
      mobileSurface={mobileSurface}
    >
      <Conversation
        snapshot={paneSnapshot}
        routeSnapshot={routeSnapshot}
        sessionAddress={presentedSessionId}
        selectedSessionId={sessionId}
        selectedUnavailable={unavailable}
        draftMode={draftMode}
        transcriptPending={timelinePending}
        reviewActive={focused && !hidden}
        warmPaintHandoff={warmDraftHandoff}
        onEntryRevealed={onEntryRevealed}
        onEntryStalled={onEntryStalled}
        onTranscriptHiddenChange={transcriptHidden.set}
        renderAssistantRow={renderAssistantRow}
        {...props}
        promotedDraftId={draftPromotion && sessionId === presentedSessionId ? submittedDraftId.current : ''}
        onInheritSession={onInheritSession}
        submit={submit}
        goalIsland={goalIsland}
        contextIndicator={contextIndicator}
        usageReadout={usageReadout}
        transcriptCover={unavailable ? undefined : surfaceCover}
        transcriptListHeld={listHeld && showingIncoming}
        transcriptSnapshot={transcriptSnapshot}
        sessionWork={sessionWork}
        restoreRevision={returnHold.restoreRevision + catchUps}
      />
      {/* Until the session's lane is in hand its composer can only be drawn for no session, or for the one the pane
          leaves: the conversation is covered whole, composer included, and its own composer shows with its lane. */}
      {lanePending ? (
        <div className="pane-surface-cover" data-lane-pending="">
          <DesktopLoadingSurface label={t('Loading conversation…')} brand delayed />
        </div>
      ) : null}
      {unavailable ? <SessionUnavailableCover onRetry={retry} /> : null}
    </PaneContextPrefetch>
  );
});

// Relay hops drop per-session lane pushes on a congested or backgrounded leg,
// and stateResync restores only the bound session's lane. Only the remote shim
// fires this event.
const recoverSessionLanesFromRemoteGap = (): void => {
  defaultSessionLaneStore.evictInactive();
  for (const sessionId of defaultSessionLaneStore.subscribedSessionIds()) {
    void requestSessionRead(sessionId, { refresh: true });
  }
};
if (typeof window !== 'undefined') {
  window.addEventListener('mixdog:remote-state-gap', recoverSessionLanesFromRemoteGap);
}

let sessionGoalModuleLoaded = false;
let sessionGoalModulePromise: Promise<typeof import('./SessionGoalIsland')> | null = null;
const sessionGoalModuleListeners = new Set<() => void>();
export function preloadSessionGoalIsland(): Promise<typeof import('./SessionGoalIsland')> {
  sessionGoalModulePromise ||= import('./SessionGoalIsland').then(
    (module) => {
      sessionGoalModuleLoaded = true;
      for (const listener of sessionGoalModuleListeners) listener();
      return module;
    },
    (error) => {
      sessionGoalModulePromise = null;
      throw error;
    }
  );
  return sessionGoalModulePromise;
}
function subscribeSessionGoalModule(listener: () => void): () => void {
  sessionGoalModuleListeners.add(listener);
  return () => {
    sessionGoalModuleListeners.delete(listener);
  };
}
const readSessionGoalModuleLoaded = () => sessionGoalModuleLoaded;
const SessionGoalIsland = React.lazy(() =>
  preloadSessionGoalIsland().then((module) => ({ default: module.SessionGoalIsland }))
);

/** Holds a boot reveal until a restored Goal capsule has painted, so it never
 *  pops in above the composer after the shell is shown. */
function GoalIslandBootReady({ bootKey }: { bootKey: string }) {
  useEffect(() => {
    reportBootSurfaceReady('goal-island', bootKey);
  }, [bootKey]);
  return null;
}

/** Goal capsule for the composer, on its own part of the lane. */
export function PaneGoalIsland({ sessionId, hidden }: { sessionId: string; hidden: boolean }) {
  const lane = usePaneSlice(hidden ? '' : sessionId, goalIslandSlice);
  const shows = useContext(GoalIslandShowsContext);
  const snapshot = useMemo(() => {
    if (shows === 'all') return lane;
    const finished = lane.goal?.status === 'complete' || lane.goal?.status === 'stopped';
    return { ...lane, todo: null, goal: finished ? null : lane.goal };
  }, [lane, shows]);
  const goalPresent = Boolean(snapshot.goal) || todoPresent(snapshot.todo);
  const moduleLoaded = useSyncExternalStore(
    subscribeSessionGoalModule,
    readSessionGoalModuleLoaded,
    readSessionGoalModuleLoaded
  );
  if (!goalPresent && !moduleLoaded) return null;
  if (goalPresent) beginBootSurface('goal-island', sessionId);
  return (
    <React.Suspense fallback={goalPresent ? <span hidden data-entry-pending /> : null}>
      <SessionGoalIsland snapshot={snapshot} />
      {goalPresent ? <GoalIslandBootReady bootKey={sessionId} /> : null}
    </React.Suspense>
  );
}

/** Context gauge alone, for the desktop composer footer, on the lane's context reading. */
export function PaneContextIndicator({
  sessionId,
  hidden,
  onViewDetails,
}: {
  sessionId: string;
  hidden: boolean;
  onViewDetails?: () => void;
}) {
  const snapshot = usePaneSlice(hidden ? '' : sessionId, contextSlice);
  const [cardOpen, setCardOpen] = useState(false);
  // The ring's card, the one place that shows it, opens at rest far more than mid-turn: its cost is read once settled.
  const cost = useSessionCost(hidden ? '' : sessionId, snapshot, cardOpen && !atWork(snapshot));
  const priced = useMemo(
    () => (snapshot.stats ? { ...snapshot, stats: { ...snapshot.stats, costUsd: cost?.usd ?? 0 } } : snapshot),
    [snapshot, cost]
  );
  return <ContextUsageIndicator snapshot={priced} onOpenChange={setCardOpen} onViewDetails={onViewDetails} />;
}

/** The composer line's speed and cache-hit readout, on the lane's usage totals. */
function PaneUsageReadout({
  sessionId,
  hidden,
  onOpenUsage,
}: {
  sessionId: string;
  hidden: boolean;
  onOpenUsage(): void;
}) {
  // A bot's home thread or a group room (agent mode) reads routines here; a coding session its usage.
  return agentIdOfHomeSession(sessionId) || roomIdOfSession(sessionId) ? (
    <ComposerRoutineReadout sessionId={sessionId} hidden={hidden} />
  ) : (
    <PaneCodingUsageReadout sessionId={sessionId} hidden={hidden} onOpenUsage={onOpenUsage} />
  );
}

function PaneCodingUsageReadout({
  sessionId,
  hidden,
  onOpenUsage,
}: {
  sessionId: string;
  hidden: boolean;
  onOpenUsage(): void;
}) {
  const snapshot = usePaneSlice(hidden ? '' : sessionId, usageSlice);
  const spinner = usePaneSpinner(hidden ? '' : sessionId, undefined, sameLiveSample);
  const live = useMemo(() => (spinner === undefined ? snapshot : { ...snapshot, spinner }), [snapshot, spinner]);
  return <ComposerUsageReadout snapshot={live} onOpenUsage={onOpenUsage} />;
}

type SnapshotUtilityDockProps = Omit<
  React.ComponentProps<typeof import('./UtilityDock')['UtilityDock']>,
  'snapshot'
> & {
  snapshotStore: DesktopSnapshotStore;
  hidden: boolean;
};

/** The dock's snapshot, followed only while shown. Hidden, the dock keeps only the project it showed, not the snapshot:
 *  its tree and git state are keyed by it, so a return presents them as they were in its first commit. A hook of its own
 *  so the dock's long-lived callbacks share no closure context with the snapshot. */
function useUtilityDockSnapshot(store: DesktopSnapshotStore, hidden: boolean): Snapshot {
  const hostSnapshot = useDesktopSnapshotSelector(store, selectDesktopSnapshot, desktopDockSnapshotsEqual, !hidden);
  const shownProjectRef = useRef<Snapshot>(EMPTY_SNAPSHOT);
  useLayoutEffect(() => {
    if (hidden) return;
    const held = shownProjectRef.current;
    if (held.currentProject === hostSnapshot.currentProject && held.project === hostSnapshot.project) return;
    shownProjectRef.current = { currentProject: hostSnapshot.currentProject, project: hostSnapshot.project };
  }, [hidden, hostSnapshot]);
  return hidden ? shownProjectRef.current : hostSnapshot;
}

export const SnapshotUtilityDock = memo(function SnapshotUtilityDock({
  snapshotStore,
  hidden,
  prewarm = false,
  ...props
}: SnapshotUtilityDockProps) {
  // A prewarmed slot activates while still hidden, so the dock body exists
  // before the first expand (user: 사이드탭 즉시 열리게).
  const [activated, setActivated] = useState(!hidden || prewarm);
  useEffect(() => {
    if ((!hidden || prewarm) && !activated) setActivated(true);
  }, [activated, hidden, prewarm]);
  const snapshot = useUtilityDockSnapshot(snapshotStore, hidden);
  // Read at the moment of use: the dock's snapshot slice skips model changes.
  const readComposerModel = useCallback(
    // A focused session owns the engine snapshot's model; a draft composer
    // (blank engine) paints its own selection.
    () => draftModelSelectionFromSnapshot(snapshotStore.getSnapshot()) ?? focusedDraftModelSelection(),
    [snapshotStore]
  );
  const dockModule = useDeferredModule(utilityDockModule, { load: activated || !hidden });
  if (!activated && hidden) return null;
  if (!dockModule) return <InitialSurface />;
  const UtilityDock = dockModule.UtilityDock;
  return <UtilityDock {...props} prewarm={prewarm} snapshot={snapshot} readComposerModel={readComposerModel} />;
});
