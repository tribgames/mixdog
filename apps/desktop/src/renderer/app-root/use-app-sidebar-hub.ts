import type React from 'react';
import { useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { SHOW_IMPORTED_CHATS_EVENT } from '../import-conversation-events';
import { pruneExplorerRoots, setCurrentExplorerProject } from '../explorer-root-cache';
import { useAppSidebarSurface } from '../use-app-sidebar-surface';
import { loadSidebarPanelModule, type SidebarPanelKey } from '../app-shell-components';
import { DEFAULT_SIDEBAR_VIEW_ORDER } from '../sidebar-view-layout';
import { useSessionPanelShown } from '../pane-side-dock-hooks';
import { isConversationTabSelection, useAppMobileBack, useAppMobileInitialClose } from '../app-shell-mobile-back';
import { useSideViewPrefetch, useSideViewSelection, useSideViewReordering } from '../app-shell-side-views';
import { createAppSideViewDescriptors } from '../app-side-view-descriptors';
import { navigationKey } from '../text-format';
import { useStableEvent } from '../use-stable-event';
import type { WorkspaceSelection, WorkspaceTab } from '../navigation';
import type { useAppShellPanels } from '../use-app-shell-panels';
import type { useAppSideDocks } from '../use-app-side-docks';
import type { useSessionPaneSurfaces } from '../use-session-pane-surfaces';
import type { useAppProjectCatalog } from '../use-app-project-catalog';
import type { useDesktopUpdater } from '../use-desktop-updater';
import type { WorkbenchQuickAccessMode } from '../workbench-overlays-loader';
import type { ExtensionsSection } from '../extension-sections';
import type { PaneLeaf } from '../pane-layout';
import type { usePaneTabClose } from '../use-pane-tab-close';
import type { useAppTaskLifecycle } from './use-app-task-lifecycle';

export interface UseAppSidebarHubOptions {
  schedulesOpen: boolean;
  webhooksOpen: boolean;
  projectsOpen: boolean;
  sidebarOpen: boolean;
  applySidebarOpen: (open: boolean, motion?: 'animated' | 'instant') => void;
  sidebarViewGroups: ReturnType<typeof useAppSideDocks>['sidebarViewGroups'];
  loadedSidebarPanels: ReturnType<typeof useAppShellPanels>['loadedSidebarPanels'];
  failedSidebarPanels: ReturnType<typeof useAppShellPanels>['failedSidebarPanels'];
  mountedSidebarPanels: ReturnType<typeof useAppShellPanels>['mountedSidebarPanels'];
  sidebarPanes: ReturnType<typeof useAppShellPanels>['sidebarPanes'];
  markSidebarPanelFailed: ReturnType<typeof useAppShellPanels>['markSidebarPanelFailed'];
  retrySidebarPanel: ReturnType<typeof useAppShellPanels>['retrySidebarPanel'];
  closeSidebarPanels: () => void;
  mountSidebarPanel: ReturnType<typeof useAppShellPanels>['mountSidebarPanel'];
  runningAutomationNames: { schedule: Set<string>; webhook: Set<string> };
  projects: ReturnType<typeof useAppProjectCatalog>['projects'];
  projectCatalogReady: boolean;
  selectedProjectPath: string;
  /** The Project the Search view lists. */
  quickAccessProjectPath?: string;
  extensionsSection: ExtensionsSection;
  setExtensionsSection: (section: ExtensionsSection) => void;
  closeSidebarForNavigation: (motion?: 'animated' | 'instant') => void;
  startTask: ReturnType<typeof useAppTaskLifecycle>['startTask'];
  openStudioTab: (leafId?: string) => void;
  /** The Studio rail entry: the open Studio tab comes forward, else one opens.
   *  Returns that tab's key. */
  focusStudioTab: () => string;
  /** The Sessions rail entry: in single-tab mode the pane's conversation comes forward from behind Studio. */
  focusConversationTab: () => void;
  openSession: (sessionId: string, force?: boolean, title?: string) => Promise<void>;
  refreshProjects: ReturnType<typeof useAppProjectCatalog>['refreshProjects'];
  renameProject: (oldPath: string, newPath: string) => Promise<void>;
  removeProject: (path: string) => Promise<void>;

  bottomPanel: ReturnType<typeof useAppShellPanels>['bottomPanel'];
  focusedPaneDockOpen: boolean;
  paneSideDocks: ReturnType<typeof useAppSideDocks>['paneSideDocks'];
  closePaneRightRegion: (leafId: string) => void;
  focusedLeafIdRef: React.MutableRefObject<string>;
  paneLeavesRef: React.MutableRefObject<PaneLeaf[]>;
  paneLeaves: readonly PaneLeaf[];
  focusedLeafId: string;
  focusedPaneSelection?: WorkspaceSelection | null;
  activatePaneTab?: (leafId: string, key: string) => void;
  navigateTab?: (tab: WorkspaceTab, leafId?: string) => void;
  closeTab?: (leafId: string, tab: WorkspaceTab) => void;

  settingsOpen: boolean;
  setSettingsOpen: (open: boolean) => void;
  commandSurface: string | null;
  setCommandSurface: ReturnType<typeof useAppShellPanels>['setCommandSurface'];
  setCommandSurfaceSessionId: (id: string) => void;
  onboardingOpen: boolean;
  setOnboardingOpen: (open: boolean) => void;
  quickAccessMode: WorkbenchQuickAccessMode | null;
  setQuickAccessMode: (mode: WorkbenchQuickAccessMode | null) => void;
  pendingUnsavedClose: ReturnType<typeof usePaneTabClose>['pendingUnsavedClose'];
  cancelPendingTabClose: () => void;
  updateDialogOpen: boolean;
  updaterState: ReturnType<typeof useDesktopUpdater>['state'];
  closeDesktopUpdate: () => void;

  trackSidebarPanelModule: (name: string, promise: Promise<unknown>) => void;
  workbenchSideLayout: ReturnType<typeof useAppSideDocks>['workbenchSideLayout'];
  sideViewPlaces: Pick<ReturnType<typeof useAppSideDocks>['sideViewPlaces'], 'showInSidePanel' | 'showSideView'>;
  activeSideViews: ReturnType<typeof useAppSideDocks>['activeSideViews'];
  setActiveSideViews: React.Dispatch<React.SetStateAction<ReturnType<typeof useAppSideDocks>['activeSideViews']>>;
  browserSurfaces: ReturnType<typeof useSessionPaneSurfaces>['browserSurfaces'];
  sessionPaneSurfaces: ReturnType<typeof useSessionPaneSurfaces>;
  setSessionSideSurface: ReturnType<typeof useSessionPaneSurfaces>['setSessionSideSurface'];
  setSessionPanelView: ReturnType<typeof useSessionPaneSurfaces>['setSessionPanelView'];
}

/** Every rail page that shows beside others is mounted with them: a click mounts only the one it picks. */
function useMountCombinedPanels({
  workbenchSideLayout,
  activeLeft,
  sidebarOpen,
  mountSidebarPanel,
  trackSidebarPanelModule,
}: Pick<
  UseAppSidebarHubOptions,
  'workbenchSideLayout' | 'sidebarOpen' | 'mountSidebarPanel' | 'trackSidebarPanelModule'
> & { activeLeft: UseAppSidebarHubOptions['activeSideViews']['left'] }) {
  const { left, panel = [] } = workbenchSideLayout.layout;
  const group = left.find((members) => activeLeft && members.includes(activeLeft)) ?? [];
  const panelShown = useSessionPanelShown();
  const shown = [...(sidebarOpen && group.length > 1 ? group : []), ...(panelShown ? panel : [])]
    .filter((id) => DEFAULT_SIDEBAR_VIEW_ORDER.includes(id as SidebarPanelKey))
    .join(' ');
  useEffect(() => {
    for (const id of shown.split(' ').filter(Boolean) as SidebarPanelKey[]) {
      mountSidebarPanel(id);
      trackSidebarPanelModule(id, loadSidebarPanelModule[id]());
    }
  }, [shown, mountSidebarPanel, trackSidebarPanelModule]);
}

export function useAppSidebarHub({
  schedulesOpen,
  webhooksOpen,
  projectsOpen,
  sidebarOpen,
  applySidebarOpen,
  sidebarViewGroups,
  loadedSidebarPanels,
  failedSidebarPanels,
  mountedSidebarPanels,
  sidebarPanes,
  markSidebarPanelFailed,
  retrySidebarPanel,
  closeSidebarPanels,
  mountSidebarPanel,
  runningAutomationNames,
  projects,
  projectCatalogReady,
  selectedProjectPath,
  quickAccessProjectPath,
  extensionsSection,
  setExtensionsSection,
  closeSidebarForNavigation,
  startTask,
  openStudioTab,
  focusStudioTab,
  focusConversationTab,
  openSession,
  refreshProjects,
  renameProject,
  removeProject,
  bottomPanel,
  focusedPaneDockOpen,
  paneSideDocks,
  closePaneRightRegion,
  focusedLeafIdRef,
  paneLeavesRef,
  paneLeaves,
  focusedLeafId,
  focusedPaneSelection,
  activatePaneTab,
  navigateTab,
  closeTab,
  settingsOpen,
  setSettingsOpen,
  commandSurface,
  setCommandSurface,
  setCommandSurfaceSessionId,
  onboardingOpen,
  setOnboardingOpen,
  quickAccessMode,
  setQuickAccessMode,
  pendingUnsavedClose,
  cancelPendingTabClose,
  updateDialogOpen,
  updaterState,
  closeDesktopUpdate,
  trackSidebarPanelModule,
  workbenchSideLayout,
  sideViewPlaces,
  activeSideViews,
  setActiveSideViews,
  browserSurfaces,
  sessionPaneSurfaces,
  setSessionSideSurface,
  setSessionPanelView,
}: UseAppSidebarHubOptions) {
  const {
    sidebarNewTask,
    sidebarNewStudio,
    sidebarPanel,
    sidebarResumeSession,
    renderSidebarPanel,
    openProjectSettings,
    projectEditorHost,
    projectAddHost,
    openProjectAdd,
    revealedProject,
  } = useAppSidebarSurface({
    schedulesOpen,
    webhooksOpen,
    projectsOpen,
    sidebarOpen,
    viewGroups: sidebarViewGroups,
    loadedSidebarPanels,
    failedSidebarPanels,
    mountedSidebarPanels,
    sidebarPanes,
    markSidebarPanelFailed,
    retrySidebarPanel,
    runningAutomationNames,
    projects,
    projectsReady: projectCatalogReady,
    selectedProjectPath,
    extensionsSection,
    onExtensionsSectionChange: setExtensionsSection,
    closeSidebarForNavigation,
    startTask,
    openStudio: openStudioTab,
    openSession,
    refreshProjects,
    renameProject,
    removeProject,
  });

  const lastConversationKeyRef = useRef('');
  if (focusedPaneSelection && isConversationTabSelection(focusedPaneSelection)) {
    lastConversationKeyRef.current = navigationKey(focusedPaneSelection);
  }
  const nonConversationTabOpen = Boolean(focusedPaneSelection && !isConversationTabSelection(focusedPaneSelection));
  const returnFromNonConversationTab = (): boolean | undefined => {
    const leaf = paneLeavesRef.current.find((candidate) => candidate.id === focusedLeafIdRef.current);
    if (!leaf) return false;
    const active = leaf.tabs.find((tab) => navigationKey(tab) === leaf.activeKey);
    if (!active || isConversationTabSelection(active)) return undefined;
    const preferredKey = lastConversationKeyRef.current;
    const target =
      (preferredKey
        ? leaf.tabs.find((tab) => navigationKey(tab) === preferredKey && isConversationTabSelection(tab))
        : undefined) ?? [...leaf.tabs].reverse().find((tab) => isConversationTabSelection(tab));
    if (target && activatePaneTab && navigateTab) {
      const key = navigationKey(target);
      activatePaneTab(leaf.id, key);
      navigateTab({ key, title: '', selection: target }, leaf.id);
      return undefined;
    }
    if (closeTab) closeTab(leaf.id, { key: navigationKey(active), title: '', selection: active });
    // Keep armed until nonConversationTabOpen actually flips false (closeTab
    // may open an unsaved-changes confirm or focus another utility tab).
    return false;
  };

  useAppMobileBack({
    nonConversationTabOpen,
    returnFromNonConversationTab,
    sidebarOpen,
    applySidebarOpen,
    sidebarSubPanelOpen: schedulesOpen || webhooksOpen || projectsOpen,
    closeSidebarSubPanel: closeSidebarPanels,
    bottomPanelOpen: bottomPanel.open,
    setBottomPanelOpen: bottomPanel.setOpen,
    focusedPaneDockOpen,
    // Fold the displayed unit (session surface included), as the dock's own
    // close button does; a raw pane-entry fold would leave a session-owned
    // visualize/browser/terminal/diff showing.
    closeFocusedPaneDock: () => closePaneRightRegion(focusedLeafIdRef.current),
    settingsOpen,
    setSettingsOpen,
    commandSurface,
    closeCommandSurface: () => {
      setCommandSurface(null);
      setCommandSurfaceSessionId('');
    },
    onboardingOpen,
    setOnboardingOpen,
    quickAccessMode,
    closeQuickAccess: () => setQuickAccessMode(null),
    pendingUnsavedClose: Boolean(pendingUnsavedClose),
    cancelPendingTabClose,
    updateDialogOpen,
    updaterState,
    closeDesktopUpdate,
  });

  useAppMobileInitialClose({
    applySidebarOpen,
    closeFocusedPaneDock: (leafId) => paneSideDocks.setOpen(leafId, false),
    setBottomPanelOpen: bottomPanel.setOpen,
    focusedLeafIdRef,
  });

  // The Search tree's cached root listing lives with the project the app is on
  // and the registered projects: the current one stays, a removed one leaves.
  useEffect(() => setCurrentExplorerProject(quickAccessProjectPath ?? ''), [quickAccessProjectPath]);
  useEffect(() => {
    if (projectCatalogReady) pruneExplorerRoots(projects.map((project) => project.path));
  }, [projectCatalogReady, projects]);

  const prefetchWorkbenchSideView = useSideViewPrefetch(trackSidebarPanelModule, quickAccessProjectPath);
  const sideViewDescriptors = useMemo(
    () => createAppSideViewDescriptors(prefetchWorkbenchSideView, focusStudioTab, focusConversationTab),
    [prefetchWorkbenchSideView, focusStudioTab, focusConversationTab]
  );
  // A Studio panel row (a board, or "전체"): Studio comes forward showing it
  // (the phone drawer closes first so it is visible).
  const sidebarShowStudio = useStableEvent(() => {
    closeSidebarForNavigation();
    focusStudioTab();
  });

  const selectWorkbenchSideView = useSideViewSelection({
    sideOf: workbenchSideLayout.sideOf,
    groupFor: workbenchSideLayout.groupFor,
    showInSidePanel: sideViewPlaces.showInSidePanel,
    showAtHome: workbenchSideLayout.showAtHome,
    selectDock: paneSideDocks.select,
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
    pendingBrowserAutoReveal: sessionPaneSurfaces.pendingBrowserAutoReveal,
    setSessionSideSurface,
    setSessionPanelView,
    explorerProjectPath: quickAccessProjectPath,
  });

  useMountCombinedPanels({
    workbenchSideLayout,
    activeLeft: activeSideViews.left,
    sidebarOpen,
    mountSidebarPanel,
    trackSidebarPanelModule,
  });

  // "View chats" after a batch import lands on the Sessions list without
  // toggling it closed when it is already showing; the open chat stays.
  useEffect(() => {
    const show = () => {
      setSettingsOpen(false);
      const showing =
        workbenchSideLayout.sideOf('sessions') === 'left' && activeSideViews.left === 'sessions' && sidebarOpen;
      if (!showing) selectWorkbenchSideView('sessions');
    };
    window.addEventListener(SHOW_IMPORTED_CHATS_EVENT, show);
    return () => window.removeEventListener(SHOW_IMPORTED_CHATS_EVENT, show);
  }, [activeSideViews.left, selectWorkbenchSideView, setSettingsOpen, sidebarOpen, workbenchSideLayout.sideOf]);

  const { moveWorkbenchSideGroup, moveWorkbenchSideView } = useSideViewReordering(
    workbenchSideLayout.sideOf,
    workbenchSideLayout.moveGroup,
    workbenchSideLayout.moveView,
    setActiveSideViews,
    applySidebarOpen
  );

  useLayoutEffect(() => {
    if (workbenchSideLayout.layout.left.length === 0 && sidebarOpen) {
      applySidebarOpen(false);
    }
  }, [applySidebarOpen, sidebarOpen, workbenchSideLayout.layout.left.length]);

  const { showSideView } = sideViewPlaces;
  useLayoutEffect(() => {
    if (!sidebarPanel) return;
    const side = workbenchSideLayout.sideOf(sidebarPanel);
    if (side === 'right') {
      paneSideDocks.open(focusedLeafIdRef.current, sidebarPanel);
      return;
    }
    if (side === 'panel') {
      showSideView(sidebarPanel);
      return;
    }
    setActiveSideViews((current) => (current.left === sidebarPanel ? current : { ...current, left: sidebarPanel }));
  }, [
    paneSideDocks.open,
    sidebarPanel,
    workbenchSideLayout.sideOf,
    showSideView,
    setActiveSideViews,
    focusedLeafIdRef,
  ]);

  return {
    sidebarNewTask,
    sidebarNewStudio,
    sidebarShowStudio,
    sidebarPanel,
    sidebarResumeSession,
    renderSidebarPanel,
    openProjectSettings,
    projectEditorHost,
    projectAddHost,
    openProjectAdd,
    revealedProject,
    sideViewDescriptors,
    selectWorkbenchSideView,
    moveWorkbenchSideGroup,
    moveWorkbenchSideView,
  };
}
