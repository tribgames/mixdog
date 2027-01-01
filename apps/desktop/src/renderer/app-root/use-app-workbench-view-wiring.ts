import { focusTabWindow, openSurfaceOfOut } from '../separate/out-parts';
import { navigationKey } from '../text-format';
import { useStableEvent } from '../use-stable-event';
import { useAppWorkbenchViews } from './use-app-workbench-views';
import { useProjectEntryMove, useProjectEntryRename } from './use-project-entry-rename';
import type { AppWorkspaceShell } from './use-app-workspace-shell';
import type { AppNavigationShell } from './use-app-navigation-shell';
import type { AppSessionLifecycle } from './use-app-session-lifecycle';
import type { AppSessionCommands } from './use-app-session-commands';
import type { AppSelectionContext } from './use-app-selection-context';
import type { AppTabWorkflow } from './use-app-tab-workflow';
import type { AppWorkbenchHubs } from './use-app-workbench-hubs';

/** Stable sidebar entry callbacks (project/session context menus). */
export function useSidebarEntryEvents(
  shell: Pick<AppWorkspaceShell, 'paneWorkspace' | 'shellPanels'>,
  nav: Pick<AppNavigationShell, 'closeSidebarForNavigation' | 'stageNewTaskProject'>,
  startTask: AppSessionLifecycle['taskLifecycle']['startTask'],
  commands: Pick<AppSessionCommands, 'openSession' | 'renameProject' | 'openProjectInExplorer'>,
  tabWorkflow: Pick<AppTabWorkflow, 'openOverShownView'>,
  hubs: Pick<AppWorkbenchHubs, 'openProjectSettings' | 'activatePaneSurface'>
) {
  const { paneWorkspace, shellPanels } = shell;
  const { closeSidebarForNavigation, stageNewTaskProject } = nav;
  const { openSession, renameProject, openProjectInExplorer } = commands;
  const { openOverShownView } = tabWorkflow;
  const { openProjectSettings, activatePaneSurface } = hubs;

  // + on a sidebar project section: a fresh task staged in that project.
  const sidebarNewProjectTask = useStableEvent((projectPath: string) => {
    closeSidebarForNavigation();
    openOverShownView('', () => {
      startTask();
      stageNewTaskProject(projectPath);
    });
  });
  // Sidebar right-click menus. "Open to the Side" is the drag-to-split result
  // (a new pane right of the focused one, the selection following it); the
  // row's label is the catalog title, not a pin. Inheritance needs the
  // session's own tab, so it opens the session first and then its /inherit surface.
  const sidebarOpenSessionInSplit = useStableEvent((sessionId: string) => {
    closeSidebarForNavigation();
    const selection = { kind: 'session', id: sessionId } as const;
    if (focusTabWindow(selection)) return;
    const split = () => paneWorkspace.splitLeafAt(paneWorkspace.focusedLeafId, 'right', selection);
    paneWorkspace.changePanes(split, () => {
      split();
      activatePaneSurface(selection);
    });
  });
  const sidebarInheritSession = useStableEvent((sessionId: string) => {
    closeSidebarForNavigation();
    if (openSurfaceOfOut(sessionId, 'inherit')) return;
    openOverShownView(
      navigationKey({ kind: 'session', id: sessionId }),
      () => void openSession(sessionId).then(() => shellPanels.openConversationCommandSurface('inherit', sessionId))
    );
  });
  const sidebarRenameProject = useStableEvent((projectPath: string, alias: string) => {
    void renameProject(projectPath, alias);
  });
  // Host-only: a remote surface has no file manager, so the item is hidden
  // whenever the project actions omit the reveal.
  const sidebarRevealProjectEvent = useStableEvent((projectPath: string) => {
    void openProjectInExplorer?.(projectPath);
  });
  const sidebarRevealProject = typeof openProjectInExplorer === 'function' ? sidebarRevealProjectEvent : undefined;
  const sidebarOpenProjectSettings = useStableEvent((projectPath: string) => {
    openProjectSettings(projectPath);
  });

  return {
    sidebarNewProjectTask,
    sidebarOpenSessionInSplit,
    sidebarInheritSession,
    sidebarRenameProject,
    sidebarRevealProject,
    sidebarOpenProjectSettings,
  };
}

/** Project-entry rename, sidebar entry callbacks and the workbench side/dock/problems view renderers. */
export function useAppWorkbenchViewWiring(
  shell: AppWorkspaceShell,
  nav: AppNavigationShell,
  lifecycle: AppSessionLifecycle,
  commands: AppSessionCommands,
  context: AppSelectionContext,
  tabWorkflow: AppTabWorkflow,
  hubs: AppWorkbenchHubs,
  desktopBootReady: boolean,
  renderSessionConversation?: Parameters<typeof useAppWorkbenchViews>[0]['renderSessionConversation']
) {
  const { paneWorkspace, editorState, projectCatalog, snapshotStore, sideDocks, sessionPaneSurfaces, shellPanels } =
    shell;
  const { handleFileDirty, registerEditorSaveHandle } = editorState;
  const { projects, registeredProjectPath } = projectCatalog;
  const { paneSideDocks, setSidebarDiff, workbenchSideLayout, sideViewPlaces, closePaneRightRegion } = sideDocks;
  const { bottomPanel, problemsFilter, setProblemsFilter, problemsCollapseNonce, setProblemsCollapseNonce } =
    shellPanels;
  const {
    sessions,
    sessionCatalogReady,
    unreadSessionIds,
    sidebarSelection,
    closeSidebarForNavigation,
    resolvedDraftPrefsFor,
  } = nav;
  const { prefetchSession, renameSession, archiveSession, favoriteSession, moveSessionToProject, deleteSession } =
    commands;
  const { sessionTitle, workbenchWorkspace, selectToolProject } = context;
  const {
    dockOpenFile,
    dockOpenFileAt,
    dockOpenDiff,
    dockOpenPullRequest,
    dockOpenLeadSession,
    dockOpenAgentSession,
    dockPeekAgentSession,
    openAgentSessionPanelAsTab,
    openFileTab,
    openSessionInPlace,
    closeSessions,
    sideFileGuard,
    openProblemQuickFix,
  } = tabWorkflow;
  const {
    openProjectAdd,
    revealedProject,
    sidebarNewTask,
    sidebarNewStudio,
    sidebarShowStudio,
    sidebarResumeSession,
    sideViewDescriptors,
    renderSidebarPanel,
    quickAccessProjectPath,
    selectWorkbenchSideView,
  } = hubs;

  const entryTabSync = {
    paneWorkspace,
    paneSideDocks,
    askEdits: tabWorkflow.askEdits,
    registerWorkspaceSelection: lifecycle.taskLifecycle.registerWorkspaceSelection,
  };
  const renameProjectEntry = useProjectEntryRename(entryTabSync);
  const moveProjectEntry = useProjectEntryMove(entryTabSync);

  const {
    sidebarNewProjectTask,
    sidebarOpenSessionInSplit,
    sidebarInheritSession,
    sidebarRenameProject,
    sidebarRevealProject,
    sidebarOpenProjectSettings,
  } = useSidebarEntryEvents(shell, nav, lifecycle.taskLifecycle.startTask, commands, tabWorkflow, hubs);

  return useAppWorkbenchViews({
    sessions,
    sessionCatalogReady,
    projects,
    sidebarNewProjectTask,
    sidebarOpenSessionInSplit,
    sidebarInheritSession,
    sidebarRenameProject,
    sidebarRevealProject,
    sidebarOpenProjectSettings,
    sidebarAddProject: openProjectAdd,
    revealedProject,
    workingSessionIds: sessionTitle.workingSessionIds,
    unreadSessionIds,
    sidebarSelection,
    sidebarNewTask,
    sidebarNewStudio,
    sidebarShowStudio,
    prefetchSession,
    sidebarResumeSession,
    renameSession,
    archiveSession,
    favoriteSession,
    moveSessionToProject,
    deleteSession,
    closeSessions,
    openSessionInPlace,
    sideViewDescriptors,
    renderSidebarPanel,
    mountedSidebarPanels: shellPanels.mountedSidebarPanels,
    snapshotStore,
    quickAccessProjectPath,
    workbenchWorkspace,
    selectToolProject,
    dockOpenFile,
    dockOpenFileAt,
    dockOpenDiff,
    dockOpenPullRequest,
    dockOpenLeadSession,
    dockOpenAgentSession,
    dockPeekAgentSession,
    openAgentSessionPanelAsTab,
    renderSessionConversation,
    closeSidebarForNavigation,
    renameProjectEntry,
    moveProjectEntry,
    paneSideDocks,
    setSidebarDiff,
    registeredProjectPath,
    resolvedDraftPrefsFor,
    paneWorkspace,
    sessionPaneSurfaces,
    workbenchSideLayout,
    sideViewPlaces,
    closePaneRightRegion,
    selectWorkbenchSideView,
    openFileTab,
    sideFileGuard,
    handleFileDirty,
    registerEditorSaveHandle,
    desktopBootReady,
    bottomPanel,
    problemsFilter,
    setProblemsFilter,
    problemsCollapseNonce,
    setProblemsCollapseNonce,
    openProblemQuickFix,
  });
}
