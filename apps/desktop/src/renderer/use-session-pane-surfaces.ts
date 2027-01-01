import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { DesktopAgentPoolRow } from '../shared/contract';

import { releaseApprovalSessionState } from './ApprovalCard';
import { releaseBrowserPageRequests } from './browser-page-request';
import { noteBrowserRemoteViewer } from './browser-remote-drive';
import { lowerTakeoverBrowser } from './browser-takeover-input';
import { releaseSessionDiff } from './session-diff-cache';
import { releaseFullToolOutputs } from './tool-full-output';
import { releaseSessionSkillCatalog } from './composer-skill-mentions';
import { releaseVisualizeSession } from './visualize-store';
import { releaseComposerSkill } from './composer-skill';
import { releaseTurnChangesEpoch } from './turn-changes-model';
import { releaseTurnPreviews } from './turn-preview-model';
import { releaseTurnReviewRequests } from './turn-review-prefetch';
import { releaseSessionUndo } from './message-undo';
import { releaseDismissedShellJobs } from './background-jobs-dismissed-store';
import { releaseSessionTerminalRuns } from './terminal-run-status';
import { releaseBranchMenuHeights } from './branch-menu';
import { agentPoolStore, releaseAgentPlaces, startAgentPool } from './agent-activity-model';
import { releaseIslandSessionUsage } from './island-session-usage';
import { releaseTranscriptRowLifecycle } from './use-conversation-rows';
import { useSessionBrowserSurfaces } from './session-browser-surfaces';
import type { useSessionLane } from './session-lane-store';
import {
  recordAgentSessionPanelIdentities,
  restoredSessionSurfaces,
  SESSION_DOCK_SURFACES_KEY,
  storableSessionSurfaces,
  supersededAgentSessionPanels,
  agentSessionPanelsShown,
  withAgentSessionPanel,
  withAgentSessionPanelHost,
  withSessionDiff,
  withSessionPanelView,
  withSessionSideSurface,
  withSessionSurfaceSource,
  type AgentSessionPanelIdentity,
  type AgentSessionPanelTarget,
  type SessionSidePanelView,
  type SessionSideSurface,
  type SessionSurfaceSource,
} from './session-side-surface-policy';
import { useSessionTerminalSurfaces } from './session-terminal-surfaces';
import { forgetPanelTabOrders } from './separate/tab-slide';
import { type OutPart, opensHere, outParts, useOutParts } from './separate/out-parts';
import { separateSelf } from './separate/self';
import { useStableEvent } from './use-stable-event';
import {
  readRoutinesTilePreference,
  routinesTileOpenAfter,
  withRoutinesPanelDefault,
  writeRoutinesTileOpen,
} from './routines-tile';
import { routineOwners } from './routines-model';
import { OPEN_AGENT_PANEL_EVENT } from './agent-panel-tab';
import { useMobileRemoteSurface } from './mobile-surface';
import { record } from './record-utils';
import { useSidebarReferences } from './sidebar-reference-cache';
import type { PaneSideDockDiff } from './pane-side-dock';
import { borrowedBrowserTab, clearBorrowedBrowserTab, releaseBorrowedBrowserTabsOf } from './browser-pane-borrowed-tab';
import { forgetChildSurfacePages } from './child-surface-peeks';

const ROUTINE_OWNER_KEYS = ['channelSetup'] as const;

export type HeldAgentLane = NonNullable<ReturnType<typeof useSessionLane>>;

/** A dock view an agent reveal (or the agent panel event) left for a session
 *  no pane shows yet: selected in its pane once one shows it, in front of
 *  that session's own file tabs or diff. */
type PendingDockReveal = 'visualize' | 'routines';

/** The page a waiting browser reveal named (its session-local id, how the owner conversation names the session, and the
 *  session that hands it to the user); null when it named none. */
export type PendingBrowserPage = { tabId: string; ownerName: string; handedOverBy: string } | null;

/** The stored session surfaces; `stored` is false before this build ever
 *  wrote them (an upgrade: the pane-keyed terminals migrate, useAppSideDocks). */
function readStoredSessionSurfaces() {
  // What stands beside a conversation in a window of its own comes along with it.
  if (separateSelf()) return { ...restoredSessionSurfaces(null), stored: true };
  try {
    const raw = window.localStorage.getItem(SESSION_DOCK_SURFACES_KEY);
    return { ...restoredSessionSurfaces(JSON.parse(raw || 'null')), stored: raw !== null };
  } catch {
    return { ...restoredSessionSurfaces(null), stored: false };
  }
}

/** Hosts whose dock shows `sessionId`'s terminal, with it dropped. */
function withoutSourceHosts(
  surfaces: ReadonlyMap<string, SessionSideSurface>,
  sources: ReadonlyMap<string, SessionSurfaceSource>,
  sessionId: string
): ReadonlyMap<string, SessionSideSurface> {
  let next = surfaces;
  for (const [host, source] of sources) {
    if (source.sessionId !== sessionId) continue;
    if (next.get(host) === source.surface) next = withSessionSideSurface(next, host, null);
  }
  return next;
}

/** Whose page the browser beside `sessionId` shows. */
const borrowedOwner = (sessionId: string, surface: SessionSideSurface): string =>
  (surface === 'browser' && borrowedBrowserTab(sessionId)?.ownerSessionId) || sessionId;

function withoutBorrowedBrowsers(
  surfaces: ReadonlyMap<string, SessionSideSurface>,
  borrowers: Iterable<string>
): ReadonlyMap<string, SessionSideSurface> {
  let next = surfaces;
  for (const host of borrowers) {
    if (next.get(host) === 'browser') next = withSessionSideSurface(next, host, null);
  }
  return next;
}

/** The surfaces with those that stand in windows of their own back where they were, or without them. */
function withOutSurfaces(
  surfaces: ReadonlyMap<string, SessionSideSurface>,
  parts: Iterable<OutPart>,
  shown: boolean
): ReadonlyMap<string, SessionSideSurface> {
  let next = surfaces;
  for (const { part, beside } of parts) {
    if (!beside || (part.kind !== 'terminal' && part.kind !== 'browser')) continue;
    if (shown ? !next.has(beside) : next.get(beside) === part.kind)
      next = withSessionSideSurface(next, beside, shown ? part.kind : null);
  }
  return next;
}

/** The sessions whose panel view shows in front of their browser/terminal. */
function usePanelViewFronts() {
  const [panelViewFronts, setPanelViewFronts] = useState<ReadonlySet<string>>(() => new Set());
  const setPanelViewFront = useCallback((sessionId: string, front: boolean) => {
    setPanelViewFronts((current) => {
      if (current.has(sessionId) === front) return current;
      const next = new Set(current);
      if (front) next.add(sessionId);
      else next.delete(sessionId);
      return next;
    });
  }, []);
  return [panelViewFronts, setPanelViewFront] as const;
}

/** The sub-agent each chat's `agent-session` view shows, followed to its respawned session, and the ones it may show
 *  while `tabSessionIds` are tabs. */
function useAgentSessionPanels(tabSessionIds: readonly string[]) {
  // The sub-agent each chat's `agent-session` view shows; kept, like the
  // panel view, per chat while the view is its panel view.
  const [agentSessionPanels, setAgentSessionPanels] = useState<ReadonlyMap<string, AgentSessionPanelTarget>>(
    () => new Map()
  );
  const agentSessionPanelsRef = useRef(agentSessionPanels);
  agentSessionPanelsRef.current = agentSessionPanels;
  // Decided in render from the current tabs: a sub-agent that becomes a tab
  // leaves its panel in the commit that adds the tab, never mounted twice.
  const tabSessionKey = tabSessionIds.join('\u0000');
  // biome-ignore lint/correctness/useExhaustiveDependencies: the joined ids (tabSessionKey) are the identity of the tab list
  const tabSessions = useMemo(() => new Set(tabSessionIds), [tabSessionKey]);
  const tabSessionsRef = useRef(tabSessions);
  tabSessionsRef.current = tabSessions;
  const heldAgentLanes = useRef(new Map<string, HeldAgentLane>()).current;
  const agentPanelIdentities = useRef(new Map<string, AgentSessionPanelIdentity>()).current;
  const lastReconciled = useRef<{
    view: readonly DesktopAgentPoolRow[] | null;
    panels: ReadonlyMap<string, AgentSessionPanelTarget> | null;
    tabs: ReadonlySet<string> | null;
  }>({ view: null, panels: null, tabs: null });
  const reconcileAgentSessionPanels = useCallback(
    (view: readonly DesktopAgentPoolRow[] | null, tabs: ReadonlySet<string> = tabSessionsRef.current) => {
      const current = agentSessionPanelsRef.current;
      if (!view || current.size === 0) return;
      if (
        lastReconciled.current.view === view &&
        lastReconciled.current.panels === current &&
        lastReconciled.current.tabs === tabs
      ) {
        return;
      }
      lastReconciled.current = { view, panels: current, tabs };
      recordAgentSessionPanelIdentities(agentPanelIdentities, current, view);
      const identitiesSnapshot = new Map(agentPanelIdentities);
      const next = supersededAgentSessionPanels(current, view, identitiesSnapshot, tabs);
      if (next === current) return;
      recordAgentSessionPanelIdentities(agentPanelIdentities, next, view);
      const nextIdentitiesSnapshot = new Map(agentPanelIdentities);
      setAgentSessionPanels((latest) => supersededAgentSessionPanels(latest, view, nextIdentitiesSnapshot, tabs));
    },
    [agentPanelIdentities]
  );
  // Follow a closed sub-agent target to its respawned session on the same
  // `(parentSessionId || ownerSessionId, tag)` while an `agent-session` panel
  // is open, gated on pool view changes so progress-only ticks are no-ops.
  const hasAgentSessionPanels = agentSessionPanels.size > 0;
  useEffect(() => {
    if (!hasAgentSessionPanels) return undefined;
    const poolStore = agentPoolStore(window.mixdogDesktop);
    startAgentPool(poolStore);
    const reconcile = () => reconcileAgentSessionPanels(poolStore.getView());
    reconcile();
    return poolStore.subscribeView(reconcile);
  }, [hasAgentSessionPanels, reconcileAgentSessionPanels]);
  useEffect(() => {
    const kept = new Set([...agentSessionPanels.values()].map((target) => target.sessionId));
    for (const sessionId of heldAgentLanes.keys()) if (!kept.has(sessionId)) heldAgentLanes.delete(sessionId);
    for (const sessionId of agentPanelIdentities.keys())
      if (!kept.has(sessionId)) agentPanelIdentities.delete(sessionId);
    if (agentSessionPanels.size === 0) {
      lastReconciled.current = { view: null, panels: null, tabs: null };
      return;
    }
    reconcileAgentSessionPanels(agentPoolStore(window.mixdogDesktop).getView(), tabSessions);
  }, [agentSessionPanels, tabSessions, heldAgentLanes, agentPanelIdentities, reconcileAgentSessionPanels]);
  const shownAgentSessionPanels = useMemo(
    () => agentSessionPanelsShown(agentSessionPanels, tabSessions),
    [agentSessionPanels, tabSessions]
  );
  return {
    agentSessionPanels,
    setAgentSessionPanels,
    agentSessionPanelsRef,
    tabSessions,
    heldAgentLanes,
    agentPanelIdentities,
    shownAgentSessionPanels,
  };
}

/** `tabSessionIds`: the sessions panes hold as tabs, shown or not. A sub-agent
 *  among them is never shown in a chat's agent session panel. */
export function useSessionPaneSurfaces(tabSessionIds: readonly string[] = []) {
  const browserSurfaces = useSessionBrowserSurfaces();
  const terminalSurfaces = useSessionTerminalSurfaces();
  // Dock surfaces persist by the session that owns the dock (a pane shows
  // whichever session is in front), so a reload gives each session its own.
  const [restoredSurfaces] = useState(readStoredSessionSurfaces);
  const [sessionSideSurfaces, setSessionSideSurfaces] = useState<ReadonlyMap<string, SessionSideSurface>>(() =>
    withOutSurfaces(restoredSurfaces.surfaces, outParts(), false)
  );
  const [sessionSurfaceSources, setSessionSurfaceSources] = useState<ReadonlyMap<string, SessionSurfaceSource>>(
    () => restoredSurfaces.sources
  );
  // Sessions whose panel view opened after their browser/terminal: it shows,
  // the browser/terminal staying behind it (sessionSideDockEntryForSession).
  const [panelViewFronts, setPanelViewFront] = usePanelViewFronts();
  const [sessionPanelViews, setSessionPanelViews] = useState<ReadonlyMap<string, SessionSidePanelView>>(
    () => new Map()
  );
  const [sessionDiffs, setSessionDiffs] = useState<ReadonlyMap<string, PaneSideDockDiff>>(() => new Map());
  const {
    agentSessionPanels,
    setAgentSessionPanels,
    agentSessionPanelsRef,
    tabSessions,
    heldAgentLanes,
    agentPanelIdentities,
    shownAgentSessionPanels,
  } = useAgentSessionPanels(tabSessionIds);
  // A browser reveal waiting for its session's chain to be on screen, with
  // the page it named: one entry, so a hide, a suppression or a deletion
  // drops the page with it.
  const pendingBrowserAutoReveal = useRef(new Map<string, PendingBrowserPage>());
  const browserAutoRevealSuppressed = useRef(new Set<string>());
  const pendingDockReveals = useRef(new Map<string, PendingDockReveal>());
  const [dockRevealTick, setDockRevealTick] = useState(0);

  // Until an upgrade's pane-keyed terminals migrated, nothing is written: the
  // new key's absence is what tells a later start to migrate them.
  const [surfacesMigrated, setSurfacesMigrated] = useState(restoredSurfaces.stored);
  /** An upgrade: the sessions whose terminal the old pane-keyed dock store
   *  held open (session-side-surface-policy legacyTerminalSessions) get it
   *  back, and the session-keyed store takes over. */
  const migrateLegacyTerminals = useCallback((sessionIds: readonly string[]) => {
    setSessionSideSurfaces((current) => {
      let next = current;
      for (const sessionId of sessionIds) next = withSessionSideSurface(next, sessionId, 'terminal');
      return next;
    });
    setSurfacesMigrated(true);
  }, []);
  const out = useOutParts();
  useEffect(() => {
    if (!surfacesMigrated || separateSelf()) return;
    try {
      window.localStorage.setItem(
        SESSION_DOCK_SURFACES_KEY,
        JSON.stringify(
          storableSessionSurfaces(withOutSurfaces(sessionSideSurfaces, out.values(), true), sessionSurfaceSources)
        )
      );
    } catch {
      // The surfaces stay for this renderer's lifetime.
    }
  }, [surfacesMigrated, sessionSideSurfaces, sessionSurfaceSources, out]);

  const queueDockReveal = useCallback((sessionId: string, view: PendingDockReveal | null) => {
    if (view) pendingDockReveals.current.set(sessionId, view);
    else pendingDockReveals.current.delete(sessionId);
    setDockRevealTick((tick) => tick + 1);
  }, []);

  /** The session's own browser/terminal (or none): any child surface its
   *  dock showed gives way. */
  const setSessionSideSurface = useCallback(
    (sessionId: string, surface: SessionSideSurface | null) => {
      if (surface && !opensHere(surface, borrowedOwner(sessionId, surface))) return;
      if (surface === 'browser') browserAutoRevealSuppressed.current.delete(sessionId);
      else lowerTakeoverBrowser(sessionId);
      setPanelViewFront(sessionId, false);
      setSessionSurfaceSources((current) => withSessionSurfaceSource(current, sessionId, null));
      setSessionSideSurfaces((current) => withSessionSideSurface(current, sessionId, surface));
    },
    [setPanelViewFront]
  );

  /** A child session's terminal revealed in the dock of `hostSessionId`, the
   *  conversation of its owner chain on screen. (A child's browser page shows
   *  there as a borrowed tab instead: use-agent-browser-surface-requests.) */
  const showSessionSurface = useCallback(
    (hostSessionId: string, sourceSessionId: string, surface: 'terminal') => {
      if (hostSessionId === sourceSessionId) {
        setSessionSideSurface(hostSessionId, surface);
        return;
      }
      if (!opensHere(surface, sourceSessionId)) return;
      lowerTakeoverBrowser(hostSessionId);
      setPanelViewFront(hostSessionId, false);
      setSessionSurfaceSources((current) =>
        withSessionSurfaceSource(current, hostSessionId, { sessionId: sourceSessionId, surface })
      );
      setSessionSideSurfaces((current) => withSessionSideSurface(current, hostSessionId, surface));
    },
    [setSessionSideSurface, setPanelViewFront]
  );

  /** The session whose terminal the side panel shows for `hostSessionId`: its own, or a child's of its owner chain. */
  const setSessionTerminalSource = useCallback((hostSessionId: string, sourceSessionId: string) => {
    const source =
      hostSessionId === sourceSessionId ? null : { sessionId: sourceSessionId, surface: 'terminal' as const };
    setSessionSurfaceSources((current) => withSessionSurfaceSource(current, hostSessionId, source));
  }, []);
  /** Terminal moved to the side panel: each session's dock that showed it folds, with the view left under it. */
  const clearTerminalSurfaces = useStableEvent(() => {
    for (const [sessionId, surface] of sessionSideSurfaces) {
      if (surface !== 'terminal') continue;
      setSessionSideSurfaces((current) => withSessionSideSurface(current, sessionId, null));
      if (!panelViewFronts.has(sessionId))
        setSessionPanelViews((current) => withSessionPanelView(current, sessionId, null));
    }
  });

  const sourcesRef = useRef(sessionSurfaceSources);
  sourcesRef.current = sessionSurfaceSources;
  const hideBrowserSurface = useCallback((sessionId: string) => {
    pendingBrowserAutoReveal.current.delete(sessionId);
    const borrowers = releaseBorrowedBrowserTabsOf(sessionId);
    for (const viewer of [sessionId, ...borrowers]) lowerTakeoverBrowser(viewer);
    setSessionSideSurfaces((current) =>
      withoutBorrowedBrowsers(
        current.get(sessionId) === 'browser' ? withSessionSideSurface(current, sessionId, null) : current,
        borrowers
      )
    );
  }, []);

  const dismissBrowserSurface = useCallback(
    (sessionId: string) => {
      browserAutoRevealSuppressed.current.add(sessionId);
      // The viewer's own dock closing also drops the page it borrowed, so it
      // reopens on its own browser (every dock close path ends here).
      clearBorrowedBrowserTab(sessionId);
      hideBrowserSurface(sessionId);
    },
    [hideBrowserSurface]
  );

  const phone = useMobileRemoteSurface();
  const [routinesTile, setRoutinesTile] = useState(readRoutinesTilePreference);
  const { values: routineReferences } = useSidebarReferences(
    window.mixdogDesktop,
    ROUTINE_OWNER_KEYS,
    !phone && routinesTile === null
  );
  const owners = useMemo(() => routineOwners(record(routineReferences.channelSetup)), [routineReferences]);
  const setSessionPanelView = useCallback(
    (
      sessionId: string,
      view: SessionSidePanelView | null,
      options?: { agent?: boolean; front?: boolean; fold?: boolean }
    ) => {
      if (view === 'visualize' && !opensHere('visualize', sessionId)) return;
      const tileOpen = options?.agent ? null : routinesTileOpenAfter(sessionId, view);
      if (tileOpen !== null) {
        writeRoutinesTileOpen(tileOpen);
        setRoutinesTile(tileOpen ? 'open' : 'closed');
      }
      setPanelViewFront(sessionId, Boolean(view && options?.front));
      setSessionPanelViews((current) => withSessionPanelView(current, sessionId, view));
      // Another view (or none, unless the dock only folds) leaves the agent
      // session view: its sub-agent goes.
      if (view !== 'agent-session' && !options?.fold)
        setAgentSessionPanels((current) => withAgentSessionPanel(current, sessionId, null));
    },
    [setAgentSessionPanels, setPanelViewFront]
  );
  const showAgentSessionPanel = useCallback(
    (hostSessionId: string, target: AgentSessionPanelTarget) => {
      const alreadyShown = [...agentSessionPanelsRef.current.values()].some(
        (shown) => shown.sessionId === target.sessionId
      );
      if (!alreadyShown) agentPanelIdentities.delete(target.sessionId);
      const view = agentPoolStore(window.mixdogDesktop).getView();
      if (view) recordAgentSessionPanelIdentities(agentPanelIdentities, new Map([[hostSessionId, target]]), view);
      const formerHosts = [...agentSessionPanelsRef.current].flatMap(([host, shown]) =>
        host !== hostSessionId && shown.sessionId === target.sessionId ? [host] : []
      );
      setAgentSessionPanels((current) => withAgentSessionPanelHost(current, hostSessionId, target));
      for (const host of formerHosts) setSessionPanelView(host, null, { agent: true });
      setSessionPanelView(hostSessionId, 'agent-session', { agent: true, front: true });
    },
    [agentPanelIdentities, agentSessionPanelsRef, setAgentSessionPanels, setSessionPanelView]
  );
  // The state behind the render-time rule above: a panel whose sub-agent
  // became a tab closes for good.
  useEffect(() => {
    for (const [host, target] of agentSessionPanels) {
      if (tabSessions.has(target.sessionId)) setSessionPanelView(host, null, { agent: true });
    }
  }, [agentSessionPanels, tabSessions, setSessionPanelView]);
  // "프로필 보기" and the agent's name in its tab open that thread's panel,
  // in front of the thread's own file tabs, now or once a pane shows it.
  useEffect(() => {
    const open = (event: Event) => {
      const sessionId = String((event as CustomEvent<{ sessionId?: unknown }>).detail?.sessionId || '');
      if (!sessionId) return;
      setSessionPanelView(sessionId, 'routines');
      queueDockReveal(sessionId, 'routines');
    };
    window.addEventListener(OPEN_AGENT_PANEL_EVENT, open);
    return () => window.removeEventListener(OPEN_AGENT_PANEL_EVENT, open);
  }, [setSessionPanelView, queueDockReveal]);
  const displayedPanelViews = useMemo(() => {
    let views = phone ? sessionPanelViews : withRoutinesPanelDefault(sessionPanelViews, routinesTile, owners);
    // An agent session view with nothing it may show (its sub-agent is a tab
    // or moved to another chat) is closed in this same render.
    for (const [host, view] of views) {
      if (view === 'agent-session' && !shownAgentSessionPanels.has(host)) {
        views = withSessionPanelView(views, host, null);
      }
    }
    return views;
  }, [phone, sessionPanelViews, routinesTile, owners, shownAgentSessionPanels]);

  const setSessionDiff = useCallback((sessionId: string, diff: PaneSideDockDiff | null) => {
    setSessionDiffs((current) => withSessionDiff(current, sessionId, diff));
  }, []);

  const releaseDeletedSessionSurfaces = useCallback(
    (sessionId: string) => {
      browserAutoRevealSuppressed.current.delete(sessionId);
      pendingBrowserAutoReveal.current.delete(sessionId);
      pendingDockReveals.current.delete(sessionId);
      // Owners showing the deleted session's surfaces fold them too; every
      // borrowed page of it is forgotten, on screen or not.
      const borrowers = releaseBorrowedBrowserTabsOf(sessionId);
      for (const viewer of [sessionId, ...borrowers]) lowerTakeoverBrowser(viewer);
      clearBorrowedBrowserTab(sessionId);
      forgetChildSurfacePages(sessionId);
      forgetPanelTabOrders(sessionId);
      setSessionSideSurfaces((current) =>
        withoutBorrowedBrowsers(
          withoutSourceHosts(withSessionSideSurface(current, sessionId, null), sourcesRef.current, sessionId),
          borrowers
        )
      );
      setSessionSurfaceSources((current) => {
        let next = withSessionSurfaceSource(current, sessionId, null);
        for (const [host, source] of next) {
          if (source.sessionId === sessionId) next = withSessionSurfaceSource(next, host, null);
        }
        return next;
      });
      setSessionDiffs((current) => withSessionDiff(current, sessionId, null));
      setSessionPanelViews((current) => withSessionPanelView(current, sessionId, null));
      // Only the deleted chat's own view goes: a chat showing the deleted
      // sub-agent keeps its final transcript until the user closes it.
      setAgentSessionPanels((current) => withAgentSessionPanel(current, sessionId, null));
      setPanelViewFront(sessionId, false);
      releaseSessionDiff(sessionId);
      releaseFullToolOutputs(sessionId);
      releaseApprovalSessionState(sessionId);
      releaseSessionSkillCatalog(sessionId);
      releaseVisualizeSession(sessionId);
      releaseComposerSkill(sessionId);
      releaseTurnChangesEpoch(sessionId);
      releaseTurnPreviews(sessionId);
      releaseTurnReviewRequests(sessionId);
      releaseSessionUndo(sessionId);
      releaseDismissedShellJobs(sessionId);
      releaseSessionTerminalRuns(sessionId);
      releaseBranchMenuHeights(sessionId);
      releaseAgentPlaces(sessionId);
      releaseIslandSessionUsage(sessionId);
      releaseTranscriptRowLifecycle(sessionId);
      releaseBrowserPageRequests(sessionId);
      browserSurfaces.release(sessionId);
      terminalSurfaces.release(sessionId);
    },
    [browserSurfaces, terminalSurfaces, setAgentSessionPanels, setPanelViewFront]
  );

  useEffect(
    () =>
      window.mixdogDesktop?.onBrowserRemoteViewerChanged?.((change) => {
        noteBrowserRemoteViewer(change);
        browserSurfaces.setRemoteViewed(String(change?.sessionId || ''), change?.active === true);
      }),
    [browserSurfaces]
  );

  useEffect(
    () =>
      window.mixdogDesktop?.onBrowserSessionReleased?.((sessionId, reason) => {
        if (reason !== 'unloaded') {
          releaseBrowserPageRequests(sessionId);
          hideBrowserSurface(sessionId);
        }
        browserSurfaces.release(sessionId);
      }),
    [browserSurfaces, hideBrowserSurface]
  );

  return {
    agentSessionPanels: shownAgentSessionPanels,
    heldAgentLanes,
    showAgentSessionPanel,
    browserSurfaces,
    browserAutoRevealSuppressed,
    dismissBrowserSurface,
    hideBrowserSurface,
    pendingBrowserAutoReveal,
    pendingDockReveals,
    dockRevealTick,
    queueDockReveal,
    releaseDeletedSessionSurfaces,
    sessionDiffs,
    sessionPanelViews: displayedPanelViews,
    sessionSideSurfaces,
    sessionSurfaceSources,
    surfacesMigrated,
    migrateLegacyTerminals,
    panelViewFronts,
    setSessionDiff,
    setSessionPanelView,
    setSessionSideSurface,
    showSessionSurface,
    setSessionTerminalSource,
    clearTerminalSurfaces,
    terminalSurfaces,
  };
}
