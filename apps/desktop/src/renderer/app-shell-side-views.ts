import { useCallback, useLayoutEffect, useMemo, useRef, type MutableRefObject } from 'react';
import { DEFAULT_SIDEBAR_VIEW_ORDER } from './sidebar-view-layout';
import { loadSidebarPanelModule, type SidebarPanelKey } from './app-shell-components';
import { prefetchBrowserPane, prefetchDiffView, prefetchTerminalPane } from './lazy-widgets';
import { loadShellProfiles } from './terminal-shell-profiles';
import { sessionDiffPaneModule, visualizePaneModule } from './first-screen-deferred';
import { preloadUtilityDock, utilityDockModule } from './app-snapshot-views';
import { explorerRootSettled, loadExplorerRoot, prefetchExplorerRoot } from './explorer-root-cache';
import { loadSidebarReferences, WORKFLOW_REFERENCE_KEYS } from './sidebar-reference-cache';
import { paneActiveSelection, type PaneLeaf } from './pane-layout';
import { isSessionSidePanelView } from './session-side-surface-policy';
import { allowVisualizeReveal } from './visualize-store';
import { requestTerminalFocus } from './terminal-command-request';
import { isConversationView } from './side-view-groups';
import { leadToSideView } from './side-view-lead';
import { roomIdOfSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import { borrowedBrowserTab, showBorrowedBrowserTab } from './browser-pane-borrowed-tab';
import { latestChildBrowserPage } from './child-surface-peeks';
import { subscribeDrawerDismiss } from './drawer-intent';
import { isMobileRemoteSurface } from './mobile-surface';
import { type OpenRequestModule, useModuleOpenRequest } from './use-module-open-request';
import type { useAppSideDocks } from './use-app-side-docks';
import type { useSessionPaneSurfaces } from './use-session-pane-surfaces';
import type { WorkbenchSideViewId, WorkbenchSide, WorkbenchSideViewPlacement } from './workbench-side-view-layout';

interface SideViewRoutingActions {
  sideOf: ReturnType<typeof useAppSideDocks>['workbenchSideLayout']['sideOf'];
  groupFor?: ReturnType<typeof useAppSideDocks>['workbenchSideLayout']['groupFor'];
  /** A view attached in the side panel: shown there, or in its own place on the left while the panel has no room. */
  showInSidePanel?: ReturnType<typeof useAppSideDocks>['sideViewPlaces']['showInSidePanel'];
  showAtHome?: ReturnType<typeof useAppSideDocks>['workbenchSideLayout']['showAtHome'];
  selectDock: ReturnType<typeof useAppSideDocks>['paneSideDocks']['select'];
  activeSideViews: ReturnType<typeof useAppSideDocks>['activeSideViews'];
  setActiveSideViews: ReturnType<typeof useAppSideDocks>['setActiveSideViews'];
  sidebarOpen: boolean;
  applySidebarOpen: (open: boolean) => void;
  closeSidebarPanels: () => void;
  mountSidebarPanel: (panel: SidebarPanelKey) => void;
  trackSidebarPanelModule: (panel: SidebarPanelKey, modulePromise: Promise<unknown>) => void;
  refreshProjects: () => Promise<unknown>;
  paneLeavesRef: MutableRefObject<PaneLeaf[]>;
  focusedLeafIdRef: MutableRefObject<string>;
  /** The committed panes and focus: each navigation among them (a pane's
   *  selection, a pane added or removed, focus moving) drops a pending open. */
  paneLeaves: readonly PaneLeaf[];
  focusedLeafId: string;
  browserSurfaces: ReturnType<typeof useSessionPaneSurfaces>['browserSurfaces'];
  pendingBrowserAutoReveal: ReturnType<typeof useSessionPaneSurfaces>['pendingBrowserAutoReveal'];
  setSessionSideSurface: ReturnType<typeof useSessionPaneSurfaces>['setSessionSideSurface'];
  setSessionPanelView: ReturnType<typeof useSessionPaneSurfaces>['setSessionPanelView'];
  /** What a Visualize open waits for: its chunk, on the phone (the default). */
  visualizeOpenGate?: { module: OpenRequestModule; waits(): boolean };
  /** What an open of a dock-chunk view waits for: the dock chunk (the default). */
  dockOpenGate?: { module: OpenRequestModule; waits(): boolean };
  /** The Project Search lists: its open also waits for that project's root listing. */
  explorerProjectPath?: string;
  /** What a Search open waits for (the default: the dock chunk and the root listing). */
  searchOpenGate?: { module: OpenRequestModule; waits(): boolean };
}

const VISUALIZE_OPEN_GATE = { module: visualizePaneModule, waits: isMobileRemoteSurface };
const DOCK_OPEN_GATE = { module: utilityDockModule, waits: () => true };
/** The views UtilityDock draws. */
const DOCK_CHUNK_VIEWS: ReadonlySet<WorkbenchSideViewId> = new Set(['agents', 'source-control', 'pull-requests']);

function searchOpenGateFor(projectPath: string) {
  return {
    module: {
      peek: () => utilityDockModule.peek() && (!projectPath || explorerRootSettled(projectPath)),
      load: () =>
        Promise.all([
          utilityDockModule.load(),
          projectPath ? loadExplorerRoot(window.mixdogDesktop, projectPath).catch(() => undefined) : undefined,
        ]),
    },
    waits: () => true,
  };
}

export function useSideViewPrefetch(
  trackSidebarPanelModule: (panel: SidebarPanelKey, modulePromise: Promise<unknown>) => void,
  /** The Project the Search view's tree lists: its root is read on open intent. */
  explorerProjectPath = ''
) {
  return useCallback(
    (id: WorkbenchSideViewId) => {
      if (DEFAULT_SIDEBAR_VIEW_ORDER.includes(id as SidebarPanelKey)) {
        const panel = id as SidebarPanelKey;
        trackSidebarPanelModule(panel, loadSidebarPanelModule[panel]());
        if (panel === 'workflows') void loadSidebarReferences(window.mixdogDesktop, WORKFLOW_REFERENCE_KEYS);
        return;
      }
      if (id === 'browser') {
        void prefetchBrowserPane().catch(() => {});
        return;
      }
      if (id === 'terminal') {
        // The pane chunk and the shell list: a terminal opened next paints
        // directly (SessionTerminalTabs) with its tab named and its ⋯ ready.
        void prefetchTerminalPane().catch(() => {});
        void loadShellProfiles();
        return;
      }
      if (id === 'visualize') {
        // Its chunk stays out of the idle lane; the toggle's hover or touch-down
        // loads it, so the sheet opens with its body.
        void visualizePaneModule.load().catch(() => {});
        return;
      }
      if (id === 'ports') return;
      if (id === 'session-diff') {
        void prefetchDiffView().catch(() => {});
        void sessionDiffPaneModule.load().catch(() => {});
        return;
      }
      // Search opens on its project's file tree: the root listing is read with
      // the chunk, so the tree paints rows in the open's first frame.
      if (id === 'search') void prefetchExplorerRoot(window.mixdogDesktop, explorerProjectPath).catch(() => {});
      if (id !== 'sessions') void preloadUtilityDock().catch(() => {});
    },
    [explorerProjectPath, trackSidebarPanelModule]
  );
}

/** Selects a side view at once: the left drawer's view, or the pane dock's
 *  (with the session surface the view belongs to). */
function useSelectSideViewNow({
  sideOf,
  groupFor,
  showInSidePanel,
  showAtHome,
  selectDock,
  activeSideViews,
  setActiveSideViews,
  sidebarOpen,
  applySidebarOpen,
  closeSidebarPanels,
  mountSidebarPanel,
  trackSidebarPanelModule,
  refreshProjects,
  paneLeavesRef,
  focusedLeafIdRef,
  browserSurfaces,
  pendingBrowserAutoReveal,
  setSessionSideSurface,
  setSessionPanelView,
}: Pick<
  SideViewRoutingActions,
  | 'sideOf'
  | 'groupFor'
  | 'showInSidePanel'
  | 'showAtHome'
  | 'selectDock'
  | 'activeSideViews'
  | 'setActiveSideViews'
  | 'sidebarOpen'
  | 'applySidebarOpen'
  | 'closeSidebarPanels'
  | 'mountSidebarPanel'
  | 'trackSidebarPanelModule'
  | 'refreshProjects'
  | 'paneLeavesRef'
  | 'focusedLeafIdRef'
  | 'browserSurfaces'
  | 'pendingBrowserAutoReveal'
  | 'setSessionSideSurface'
  | 'setSessionPanelView'
>) {
  return useCallback(
    (id: WorkbenchSideViewId, paneLeafId?: string) => {
      // The browser flows to the right-side branch as the pane dock's own child.
      let side = sideOf(id);
      if (id === 'sessions') {
        closeSidebarPanels();
      } else if (DEFAULT_SIDEBAR_VIEW_ORDER.includes(id as SidebarPanelKey)) {
        const panel = id as SidebarPanelKey;
        mountSidebarPanel(panel);
        trackSidebarPanelModule(panel, loadSidebarPanelModule[panel]());
        if (panel === 'projects') void refreshProjects().catch(() => undefined);
      }
      if (side === 'panel') {
        if (showInSidePanel?.(id, paneLeafId)) return;
        side = isConversationView(id) ? 'right' : 'left';
        if (side === 'left') showAtHome?.(id);
      }
      if (side === 'right') {
        // A pane strip passes ITS leaf; window-level entry points (commands,
        // rail drops, /settings extensions) land on the focused pane's dock.
        const leafId = paneLeafId ?? focusedLeafIdRef.current;
        const leaf = paneLeavesRef.current.find((candidate) => candidate.id === leafId);
        const selection = leaf ? paneActiveSelection(leaf) : null;
        if (id === 'browser' || id === 'terminal') {
          if (selection?.kind !== 'session') return;
          if (id === 'browser') {
            const memberPage =
              roomIdOfSession(selection.id) && !borrowedBrowserTab(selection.id)
                ? latestChildBrowserPage(selection.id)
                : null;
            if (memberPage) showBorrowedBrowserTab(selection.id, memberPage);
            browserSurfaces.ensure(selection.id);
            pendingBrowserAutoReveal.current.delete(selection.id);
          } else {
            void prefetchTerminalPane().catch(() => {});
            requestTerminalFocus(selection.id);
          }
          setSessionSideSurface(selection.id, id);
        } else if (selection?.kind === 'session') {
          // Opening the visualize view by hand lets agent opens reveal it again.
          if (id === 'visualize') allowVisualizeReveal(selection.id);
          setSessionSideSurface(selection.id, null);
          // Session Diff selection belongs to this session, just like its browser
          // and terminal; another destination clears that session's selection.
          setSessionPanelView(selection.id, isSessionSidePanelView(id) ? id : null);
        }
        selectDock(leafId, id);
        return;
      }
      if (activeSideViews.left === id && sidebarOpen) {
        // Clicking the shown view folds the drawer; it is still the user's pick.
        setActiveSideViews((current) => current);
        applySidebarOpen(false);
        return;
      }
      setActiveSideViews((current) => (current.left === id ? current : { ...current, left: id }));
      applySidebarOpen(true);
      if (groupFor && groupFor(id).length > 1) leadToSideView(id);
    },
    [
      activeSideViews,
      applySidebarOpen,
      browserSurfaces,
      closeSidebarPanels,
      focusedLeafIdRef,
      mountSidebarPanel,
      paneLeavesRef,
      pendingBrowserAutoReveal,
      refreshProjects,
      selectDock,
      setSessionPanelView,
      setSessionSideSurface,
      sidebarOpen,
      sideOf,
      groupFor,
      showInSidePanel,
      showAtHome,
      trackSidebarPanelModule,
      setActiveSideViews,
    ]
  );
}

export function useSideViewSelection({
  sideOf,
  groupFor,
  showInSidePanel,
  showAtHome,
  selectDock,
  activeSideViews,
  setActiveSideViews,
  sidebarOpen,
  applySidebarOpen,
  closeSidebarPanels,
  mountSidebarPanel,
  trackSidebarPanelModule,
  refreshProjects,
  paneLeavesRef,
  focusedLeafIdRef,
  paneLeaves,
  focusedLeafId,
  browserSurfaces,
  pendingBrowserAutoReveal,
  setSessionSideSurface,
  setSessionPanelView,
  visualizeOpenGate = VISUALIZE_OPEN_GATE,
  dockOpenGate = DOCK_OPEN_GATE,
  explorerProjectPath = '',
  searchOpenGate,
}: SideViewRoutingActions) {
  const defaultSearchOpenGate = useMemo(() => searchOpenGateFor(explorerProjectPath), [explorerProjectPath]);
  const selectNow = useSelectSideViewNow({
    sideOf,
    groupFor,
    showInSidePanel,
    showAtHome,
    selectDock,
    activeSideViews,
    setActiveSideViews,
    sidebarOpen,
    applySidebarOpen,
    closeSidebarPanels,
    mountSidebarPanel,
    trackSidebarPanelModule,
    refreshProjects,
    paneLeavesRef,
    focusedLeafIdRef,
    browserSurfaces,
    pendingBrowserAutoReveal,
    setSessionSideSurface,
    setSessionPanelView,
  });
  const { request: requestVisualizeOpen, cancel: cancelVisualizeOpen } = useModuleOpenRequest({
    ...visualizeOpenGate,
    subscribeDismiss: subscribeDrawerDismiss,
  });
  const { request: requestDockOpen, cancel: cancelDockOpen } = useModuleOpenRequest({
    ...dockOpenGate,
    subscribeDismiss: subscribeDrawerDismiss,
  });
  // Search also waits for its project's root listing, so its tree opens on rows.
  const { request: requestSearchOpen, cancel: cancelSearchOpen } = useModuleOpenRequest({
    ...(searchOpenGate ?? defaultSearchOpenGate),
    subscribeDismiss: subscribeDrawerDismiss,
  });
  const navigation = paneNavigationKey(paneLeaves, focusedLeafId);
  const committedNavigation = useRef(navigation);
  const requestNavigation = useRef<string | null>(null);
  useLayoutEffect(() => {
    if (committedNavigation.current === navigation) return;
    committedNavigation.current = navigation;
    const own = requestNavigation.current === navigation;
    requestNavigation.current = null;
    if (own) return;
    cancelVisualizeOpen();
    cancelDockOpen();
    cancelSearchOpen();
  }, [cancelDockOpen, cancelSearchOpen, cancelVisualizeOpen, navigation]);
  return useCallback(
    (id: WorkbenchSideViewId, paneLeafId?: string) => {
      // At most one open waits: a request for another view drops the rest.
      let gated: 'visualize' | 'search' | 'dock' | null = null;
      if (id === 'visualize' || id === 'search') gated = id;
      else if (DOCK_CHUNK_VIEWS.has(id)) gated = 'dock';
      if (gated !== 'visualize') cancelVisualizeOpen();
      if (gated !== 'dock') cancelDockOpen();
      if (gated !== 'search') cancelSearchOpen();
      if (!gated) {
        selectNow(id, paneLeafId);
        return;
      }
      const leafId = paneLeafId ?? focusedLeafIdRef.current;
      requestNavigation.current = paneNavigationKey(paneLeavesRef.current, leafId);
      const request = { visualize: requestVisualizeOpen, dock: requestDockOpen, search: requestSearchOpen }[gated];
      request(() => selectNow(id, leafId));
    },
    [
      cancelDockOpen,
      cancelSearchOpen,
      cancelVisualizeOpen,
      focusedLeafIdRef,
      paneLeavesRef,
      requestDockOpen,
      requestSearchOpen,
      requestVisualizeOpen,
      selectNow,
    ]
  );
}

/** What a navigation changes: the focused pane and what each pane shows. */
function paneNavigationKey(leaves: readonly PaneLeaf[], focusedLeafId: string): string {
  return JSON.stringify([focusedLeafId, leaves.map((leaf) => [leaf.id, leaf.activeKey])]);
}

type SideLayout = ReturnType<typeof useAppSideDocks>['workbenchSideLayout'];

/** A drag move on the left rail; the view it lands on shows, drawer open. */
function useLeftRailMove(
  sideOf: SideLayout['sideOf'],
  move: SideLayout['moveGroup'] | SideLayout['moveView'],
  setActiveSideViews: ReturnType<typeof useAppSideDocks>['setActiveSideViews'],
  applySidebarOpen: (open: boolean) => void
) {
  return useCallback(
    (
      sourceId: WorkbenchSideViewId,
      targetSide: WorkbenchSide,
      targetRoot: WorkbenchSideViewId | null,
      placement: WorkbenchSideViewPlacement
    ) => {
      // The pane-scoped right side is a fixed set (the pure move helpers refuse
      // every cross-right move), so only the left rail actually reorders.
      if (sideOf(sourceId) !== 'left' || targetSide === 'right') return;
      move(sourceId, targetSide, targetRoot, placement);
      const landed = placement.startsWith('inside') && targetRoot ? targetRoot : sourceId;
      setActiveSideViews((current) => (current.left === landed ? current : { ...current, left: landed }));
      applySidebarOpen(true);
    },
    [applySidebarOpen, move, setActiveSideViews, sideOf]
  );
}

export function useSideViewReordering(
  sideOf: SideLayout['sideOf'],
  moveGroup: SideLayout['moveGroup'],
  moveView: SideLayout['moveView'],
  setActiveSideViews: ReturnType<typeof useAppSideDocks>['setActiveSideViews'],
  applySidebarOpen: (open: boolean) => void
) {
  return {
    moveWorkbenchSideGroup: useLeftRailMove(sideOf, moveGroup, setActiveSideViews, applySidebarOpen),
    moveWorkbenchSideView: useLeftRailMove(sideOf, moveView, setActiveSideViews, applySidebarOpen),
  };
}
