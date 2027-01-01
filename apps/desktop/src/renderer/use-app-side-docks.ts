import { useCallback, useEffect, useMemo, useRef, useState, type SetStateAction } from 'react';
import { activityRailPinsOf } from '../shared/activity-rail-layout';
import { useActivityRailLayout } from './use-activity-rail-layout';
import { useBrowserFeatureInstalled } from './browser-feature-install';
import { clearBorrowedBrowserTab } from './browser-pane-borrowed-tab';
import { isSshConnectionWindow } from './desktop-connection';
import {
  desktopFeatureEnabled,
  desktopSidebarDestinationEnabled,
  desktopUtilityDockTabEnabled,
} from './desktop-feature-config';
import { OPEN_DOCK_TAB_EVENT, SET_DOCK_OPEN_EVENT, type OpenDockTabDetail } from './open-dock-tab-event';
import { paneActiveSelection } from './pane-layout';
import type { UtilityDockTab } from './UtilityDock';
import { DEFAULT_SIDEBAR_VIEW_ORDER, type SidebarViewGroup } from './sidebar-view-layout';
import {
  initialActiveWorkbenchSideViews,
  useWorkbenchSideViewLayout,
  type WorkbenchSide,
  type WorkbenchSideViewId,
} from './workbench-side-view-layout';
import { paneDockOpenNow, paneDockOwnerOf, type PaneSideDockDiff } from './pane-side-dock';
import { useSidePanelPlacement } from './pane-side-dock-hooks';
import { paneDockOwners } from './pane-side-dock-model';
import { usePaneSideDocks } from './pane-side-dock-state';
import {
  isSessionSidePanelView,
  legacyTerminalSessions,
  paneDockEntryForSession,
  sessionPanelViewIn,
  sessionSideDockEntryForSession,
} from './session-side-surface-policy';
import { paneDockGroupsFor, paneRightGroupsFor, readRoutinesTilePreference } from './routines-tile';
import { browserSurfaceRevealPlan } from './session-browser-policy';
import { sessionRailRoom } from './session-rail-layout';
import { getSessionPanelShown } from './side-panel-preferences';
import { useMobileRemoteSurface } from './mobile-surface';
import { useSideViewPlaces } from './use-side-view-places';
import { withTabsOut } from './separate/out-parts';
import { useStableEvent } from './use-stable-event';
import { allowVisualizeReveal, answerOtherPanelViewOpen, suppressVisualizeReveal } from './visualize-store';
import { clearTerminalFocusRequest, requestTerminalFocus } from './terminal-command-request';
import type { usePaneWorkspace } from './pane-workspace-state';
import type { useSessionPaneSurfaces } from './use-session-pane-surfaces';

interface AppSideDockOptions {
  paneWorkspace: Pick<ReturnType<typeof usePaneWorkspace>, 'leaves' | 'focusedLeafId'>;
  sessionSurfaces: ReturnType<typeof useSessionPaneSurfaces>;
  applySidebarOpen: (open: boolean) => void;
  /** The only views the window offers; every one of the app without it. */
  offered?: ReadonlySet<WorkbenchSideViewId>;
}

type ActiveSideViews = Record<WorkbenchSide, WorkbenchSideViewId | null>;

function useActiveSideViews(layout: Parameters<typeof initialActiveWorkbenchSideViews>[0]) {
  const { layout: rail } = useActivityRailLayout();
  const startSideViews = initialActiveWorkbenchSideViews(layout, activityRailPinsOf(rail));
  const startSideViewsRef = useRef(startSideViews);
  startSideViewsRef.current = startSideViews;
  const [pickedSideViews, setPickedSideViews] = useState<ActiveSideViews | null>(null);
  const current = pickedSideViews ?? startSideViews;
  // A picked view that left the left side (moved to the side panel, taken out) leaves the start view.
  const present =
    current.left !== null && layout.left.some((group) => group.includes(current.left as (typeof group)[number]));
  const activeSideViews = present ? current : { ...current, left: startSideViews.left };
  const setActiveSideViews = useCallback((action: SetStateAction<ActiveSideViews>) => {
    setPickedSideViews((picked) => {
      const current = picked ?? startSideViewsRef.current;
      return typeof action === 'function' ? action(current) : action;
    });
  }, []);
  return { activeSideViews, setActiveSideViews };
}

export function useAppSideDocks({ paneWorkspace, sessionSurfaces, applySidebarOpen, offered }: AppSideDockOptions) {
  const {
    sessionDiffs,
    sessionPanelViews,
    panelViewFronts,
    sessionSideSurfaces,
    agentSessionPanels,
    setSessionDiff,
    setSessionPanelView,
    setSessionSideSurface,
    dismissBrowserSurface,
  } = sessionSurfaces;
  const browserFeatureInstalled = useBrowserFeatureInstalled();
  // The visualize view always exists: every pane header toggles it in the
  // Changes slot; a coding pane's phone switch lists it once the agent has
  // shown something (pane-side-dock).
  const availableSideViews = useMemo<WorkbenchSideViewId[]>(
    () =>
      [
        ...(desktopFeatureEnabled('sessions') ? ['sessions' as const] : []),
        'studio' as const,
        ...DEFAULT_SIDEBAR_VIEW_ORDER.filter((panel) => desktopSidebarDestinationEnabled(panel)),
        // The Ports panel belongs to server windows.
        ...(isSshConnectionWindow() ? ['ports' as const] : []),
        // Shown only on an agent's home thread (paneRightGroupsFor).
        'routines' as const,
        // Shown only on a group room (paneRightGroupsFor).
        'room' as const,
        'session-diff' as const,
        'visualize' as const,
        ...(browserFeatureInstalled ? ['browser' as const] : []),
        'terminal' as const,
        ...(['agents', 'search', 'source-control', 'pull-requests'] as const).filter((panel) =>
          desktopUtilityDockTabEnabled(panel)
        ),
        ...(desktopFeatureEnabled('usage') ? ['usage' as const] : []),
        'files' as const,
      ].filter((id) => !offered || offered.has(id)),
    [browserFeatureInstalled, offered]
  );
  // The phone combines nothing: every view opens in its own place there.
  const workbenchSideLayout = useWorkbenchSideViewLayout(availableSideViews, useMobileRemoteSurface());
  const sidebarViewGroups = useMemo<readonly SidebarViewGroup[]>(
    () =>
      [
        ...workbenchSideLayout.layout.left,
        ...workbenchSideLayout.layout.right,
        ...(workbenchSideLayout.layout.panel ?? []).map((id) => [id]),
      ]
        .map(
          (group) =>
            group.filter((id) =>
              DEFAULT_SIDEBAR_VIEW_ORDER.includes(id as (typeof DEFAULT_SIDEBAR_VIEW_ORDER)[number])
            ) as SidebarViewGroup
        )
        .filter((group) => group.length > 0),
    [workbenchSideLayout.layout]
  );
  const { activeSideViews, setActiveSideViews } = useActiveSideViews(workbenchSideLayout.layout);
  const selectionOfLeaf = (leafId: string) => {
    const leaf = paneWorkspace.leaves.find((candidate) => candidate.id === leafId);
    return leaf ? paneActiveSelection(leaf) : null;
  };
  /** The session a pane shows ('' for a draft or a non-session tab). */
  const sessionOfLeaf = (leafId: string) => {
    const selection = selectionOfLeaf(leafId);
    return selection?.kind === 'session' ? selection.id : '';
  };
  /** Who a pane's dock opens things for: its session or its New Task draft. */
  const ownerOfLeaf = (leafId: string) => paneDockOwnerOf(selectionOfLeaf(leafId));
  const paneSideDocks = usePaneSideDocks({
    leafIds: paneWorkspace.leaves.map((leaf) => leaf.id),
    groups: paneDockGroupsFor(workbenchSideLayout.layout.right),
    sessionOf: ownerOfLeaf,
    // Owned dock state follows its tab.
    paneSessions: withTabsOut(paneDockOwners(paneWorkspace.leaves)),
  });
  const { surfacesMigrated, migrateLegacyTerminals } = sessionSurfaces;
  useEffect(() => {
    if (surfacesMigrated) return;
    const owners = paneWorkspace.leaves.map((leaf) => {
      const selection = paneActiveSelection(leaf);
      return { leafId: leaf.id, sessionId: selection?.kind === 'session' ? selection.id : null };
    });
    migrateLegacyTerminals(legacyTerminalSessions(owners, paneSideDocks.entryFor));
  });
  /** The right-side groups the tab showing `sessionId` has (paneRightGroupsFor). */
  const groupsForSession = (sessionId: string) => paneRightGroupsFor(workbenchSideLayout.layout.right, sessionId);
  /** The dock entry the leaf actually shows: the pane's own entry overridden by
   *  its session's browser/terminal/diff/visualize surface. */
  const displayedDockEntry = (leafId: string, sessionId = sessionOfLeaf(leafId)) => {
    return {
      sessionId,
      entry: sessionSideDockEntryForSession(
        paneSideDocks.entryFor(leafId),
        sessionId,
        sessionSideSurfaces.get(sessionId) ?? null,
        sessionDiffs.get(sessionId) ?? null,
        sessionPanelViewIn(groupsForSession(sessionId), sessionPanelViews.get(sessionId)),
        panelViewFronts.has(sessionId),
        sessionId || ownerOfLeaf(leafId)
      ),
    };
  };
  const sessionDockOpen = useStableEvent(
    (leafId: string, sessionId: string) =>
      workbenchSideLayout.layout.right.length > 0 && displayedDockEntry(leafId, sessionId).entry.open
  );
  const dockCoversSidePanel = useSidePanelPlacement() !== 'bottom';
  /** Whether a dock opened in pane `leafId` would cover a view the user attached to the side panel. A window-wide one
   *  follows the focus into that pane, so it counts there before the pane is focused too. */
  const attachedViewShows = (leafId: string) =>
    dockCoversSidePanel &&
    Boolean(workbenchSideLayout.layout.panel?.length) &&
    getSessionPanelShown() &&
    sessionRailRoom(leafId) !== 'none';
  /** Whether the user has a view other than Visualize open where `sessionId`'s dock opens, in the pane showing it or,
   *  behind another tab, the pane it comes back in: in the dock itself, or attached to the side panel a dock covers.
   *  The Routines tile the app filled in by itself is none of theirs. */
  const otherDockViewOpen = useStableEvent((sessionId: string) => {
    if (workbenchSideLayout.layout.right.length === 0) return false;
    const owners = paneWorkspace.leaves.map((leaf) => ({ leafId: leaf.id, sessionId: sessionOfLeaf(leaf.id) }));
    const leafId =
      browserSurfaceRevealPlan(owners, sessionId, paneWorkspace.focusedLeafId).leafId ??
      paneWorkspace.leaves.find((leaf) => leaf.tabs.some((tab) => tab.kind === 'session' && tab.id === sessionId))
        ?.id ??
      '';
    const { entry } = displayedDockEntry(leafId, sessionId);
    // A session no tab holds opens in the focused pane.
    if (!paneDockOpenNow(entry)) return attachedViewShows(leafId || paneWorkspace.focusedLeafId);
    if (entry.surface !== '') return true;
    return entry.view !== 'visualize' && !(entry.view === 'routines' && readRoutinesTilePreference() === null);
  });
  useEffect(() => answerOtherPanelViewOpen(otherDockViewOpen), [otherDockViewOpen]);
  // Session-owned surfaces (visualize, browser, terminal, session diff) open
  // the dock without touching the pane entry's own `open`, so the back button
  // must follow what is displayed, not the raw pane entry.
  const focusedPaneDockOpen =
    displayedDockEntry(paneWorkspace.focusedLeafId).entry.open && workbenchSideLayout.layout.right.length > 0;
  const [sidebarDiff, setSidebarDiff] = useState<{ view: WorkbenchSideViewId; diff: PaneSideDockDiff } | null>(null);
  const closeSidebarDiff = useCallback(() => setSidebarDiff(null), []);
  const { groupFor } = workbenchSideLayout;
  useEffect(() => {
    if (sidebarDiff && !(activeSideViews.left && groupFor(activeSideViews.left).includes(sidebarDiff.view)))
      setSidebarDiff(null);
  }, [activeSideViews.left, groupFor, sidebarDiff]);

  const dismissDockEntry = (
    leafId: string,
    sessionId: string,
    entry: ReturnType<typeof sessionSideDockEntryForSession>,
    agentMayReopen = false
  ) => {
    if ((entry.surface === 'browser' || entry.surface === 'terminal') && sessionId) {
      if (entry.surface === 'browser' && agentMayReopen) {
        clearBorrowedBrowserTab(sessionId);
        setSessionSideSurface(sessionId, null);
      } else if (entry.surface === 'browser') dismissBrowserSurface(sessionId);
      else {
        clearTerminalFocusRequest(sessionId);
        setSessionSideSurface(sessionId, null);
      }
    }
    if (entry.diff?.source === 'session' && sessionId) {
      setSessionDiff(sessionId, null);
    }
    // Closing the visualize panel is the user's call: a reload or a remote
    // resume leaves it closed (the next agent open or update reveals it).
    if (sessionId && entry.open && entry.surface === '' && entry.view === 'visualize') {
      suppressVisualizeReveal(sessionId);
    }
    // The dock shows ONE child: closing folds the whole unit, so a Session
    // Diff list left under the browser/terminal must not reopen it on close.
    // Likewise a browser/terminal left behind a view opened in front of it.
    if (sessionId && entry.open && entry.surface === '' && sessionSideSurfaces.get(sessionId)) {
      setSessionSideSurface(sessionId, null);
    }
    if (sessionId && sessionPanelViews.get(sessionId)) {
      setSessionPanelView(sessionId, null, { fold: true });
    }
    // Over another session's file tabs or diff this folds only the front
    // parked for the other tabs (pane-side-dock `parked`).
    paneSideDocks.setOpen(leafId, false);
  };
  const togglePaneRightRegion = useStableEvent((leafId: string) => {
    const sessionId = sessionOfLeaf(leafId);
    // The pane as this tab sees it: another session's file tabs or diff are not its own.
    const owner = ownerOfLeaf(leafId);
    const stored = paneDockEntryForSession(paneSideDocks.entryFor(leafId), owner);
    // A terminal remembered from before it moved to the side panel is not the dock's to open again.
    const rawEntry =
      stored.surface === 'terminal' && workbenchSideLayout.sideOf('terminal') === 'panel'
        ? { ...stored, surface: '' as const }
        : stored;
    const selectedSurface = sessionSideSurfaces.get(sessionId) ?? null;
    const groups = groupsForSession(sessionId);
    const selectedPanelView = sessionPanelViewIn(groups, sessionPanelViews.get(sessionId));
    const displayedEntry = sessionSideDockEntryForSession(
      rawEntry,
      sessionId,
      selectedSurface,
      sessionDiffs.get(sessionId) ?? null,
      selectedPanelView,
      panelViewFronts.has(sessionId),
      owner
    );
    if (displayedEntry.open) {
      dismissDockEntry(leafId, sessionId, displayedEntry);
      return;
    }
    if (sessionId && selectedSurface === null && (rawEntry.surface === 'browser' || rawEntry.surface === 'terminal')) {
      if (rawEntry.surface === 'terminal') requestTerminalFocus(sessionId);
      setSessionSideSurface(sessionId, rawEntry.surface);
      paneSideDocks.setOpen(leafId, true);
      return;
    }
    if (
      sessionId &&
      selectedPanelView === null &&
      selectedSurface === null &&
      rawEntry.surface === '' &&
      isSessionSidePanelView(rawEntry.view)
    ) {
      const remembered =
        rawEntry.view === 'agent-session' && !agentSessionPanels.has(sessionId)
          ? null
          : sessionPanelViewIn(groups, rawEntry.view);
      if (!remembered) {
        const first = groups
          .map((group) => group[0])
          .find((id) => id && id !== 'browser' && id !== 'terminal' && id !== 'agent-session');
        if (!first) return;
        if (isSessionSidePanelView(first)) {
          if (first === 'visualize') allowVisualizeReveal(sessionId);
          setSessionPanelView(sessionId, first);
        }
        paneSideDocks.select(leafId, first);
        return;
      }
      if (remembered === 'visualize') allowVisualizeReveal(sessionId);
      setSessionPanelView(sessionId, remembered);
      paneSideDocks.setOpen(leafId, true);
      return;
    }
    paneSideDocks.toggle(leafId);
  });
  const toggleDock = useStableEvent(() => {
    togglePaneRightRegion(paneWorkspace.focusedLeafId);
  });
  /** `agentMayReopen`: its browser is put away, not closed for good by the user. */
  const closePaneRightRegion = useStableEvent((leafId: string, agentMayReopen?: boolean) => {
    const { sessionId, entry } = displayedDockEntry(leafId);
    dismissDockEntry(leafId, sessionId, entry, agentMayReopen);
  });
  const uncoverSidePanel = useStableEvent((leafId: string) => {
    closePaneRightRegion(leafId);
    // One that stood under the surface shown would come up instead.
    const sessionId = sessionOfLeaf(leafId);
    if (sessionSideSurfaces.has(sessionId)) setSessionSideSurface(sessionId, null);
  });
  const sideViewPlaces = useSideViewPlaces({
    workbench: workbenchSideLayout,
    activeLeft: activeSideViews.left,
    setActiveSideViews,
    applySidebarOpen,
    leafIds: paneWorkspace.leaves.map((leaf) => leaf.id),
    focusedLeafId: paneWorkspace.focusedLeafId,
    sessionOfLeaf,
    ownerOfLeaf,
    paneSideDocks,
    uncoverSidePanel,
    sessionSurfaces,
  });
  const openDockTab = useStableEvent((tab: UtilityDockTab) => {
    if (desktopUtilityDockTabEnabled(tab)) sideViewPlaces.showSideView(tab);
  });
  useEffect(() => {
    const onOpen = (event: Event) => openDockTab((event as CustomEvent<OpenDockTabDetail>).detail.tab);
    window.addEventListener(OPEN_DOCK_TAB_EVENT, onOpen);
    return () => window.removeEventListener(OPEN_DOCK_TAB_EVENT, onOpen);
  }, [openDockTab]);
  const setFocusedDockOpen = useStableEvent((open: boolean) => {
    if (open !== focusedPaneDockOpen) toggleDock();
  });
  useEffect(() => {
    const onSet = (event: Event) => setFocusedDockOpen((event as CustomEvent<{ open: boolean }>).detail.open);
    window.addEventListener(SET_DOCK_OPEN_EVENT, onSet);
    return () => window.removeEventListener(SET_DOCK_OPEN_EVENT, onSet);
  }, [setFocusedDockOpen]);

  return {
    workbenchSideLayout,
    sidebarViewGroups,
    activeSideViews,
    setActiveSideViews,
    paneSideDocks,
    displayedDockEntry,
    sessionDockOpen,
    focusedPaneDockOpen,
    sidebarDiff,
    setSidebarDiff,
    closeSidebarDiff,
    toggleDock,
    closePaneRightRegion,
    openDockTab,
    sideViewPlaces,
  };
}
