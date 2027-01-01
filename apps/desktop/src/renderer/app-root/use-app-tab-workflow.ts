import { sessionStillExists } from '../navigation-history';
import { paneActiveSelection } from '../pane-layout';
import { useEditorNavigation } from '../use-editor-navigation';
import { useStableEvent } from '../use-stable-event';
import { usePaneTabClose } from '../use-pane-tab-close';
import { usePaneTabNavigation } from '../use-pane-tab-navigation';
import { useSideFileGuardOpeners } from './use-side-file-guard';
import { bindAppFrameSideFileGuard } from './app-frame-side-file-guard';
import { useAppTabActions } from './use-app-tab-actions';
import { focusTabWindow } from '../separate/out-parts';
import { LAST_SESSION_KEY } from './use-app-task-lifecycle';
import { getSessionTabMode } from '../session-tab-mode';
import { navigationKey } from '../text-format';
import type { AppWorkspaceShell } from './use-app-workspace-shell';
import type { AppNavigationShell } from './use-app-navigation-shell';
import type { AppSessionLifecycle } from './use-app-session-lifecycle';
import type { AppSessionCommands } from './use-app-session-commands';
import type { AppSelectionContext } from './use-app-selection-context';

/** Editor navigation, tab opening/navigation/closing and the side-file guard. */
export function useAppTabWorkflow(
  shell: AppWorkspaceShell,
  nav: AppNavigationShell,
  lifecycle: AppSessionLifecycle,
  commands: AppSessionCommands,
  context: AppSelectionContext
) {
  const { paneWorkspace, shellPanels, sessionPaneSurfaces, sideDocks, editorState, setQuickAccessMode } = shell;
  const { setSessionSideSurface } = sessionPaneSurfaces;
  const { paneSideDocks, closePaneRightRegion } = sideDocks;
  const { dirtyFileKeys, editorSaveHandles, handleFileDirty } = editorState;
  const {
    setComposerFocusRequest,
    pendingConversationHandoff,
    setConversationHandoff,
    selectionRef,
    viewedSessionRef,
    unreadViewedSessionRef,
    setSelection,
    setRequestedSessionId,
  } = nav;
  const { setTabs, startTask } = lifecycle.taskLifecycle;
  const { openSession, startProject } = commands;
  const { activeProjectPath, activeTabKey } = context;
  const sessionAvailable = useStableEvent((sessionId: string) =>
    sessionStillExists(sessionId, nav.sessions, paneWorkspace.leaves)
  );
  const sessionOnScreen = useStableEvent((sessionId: string) => {
    // Any pane's front tab: a session shown in a pane without focus is on screen, so Back steps past it.
    return paneWorkspace.now().leaves.some((leaf) => {
      const shown = paneActiveSelection(leaf);
      return shown?.kind === 'session' && shown.id === sessionId;
    });
  });
  // Single tab: files and diffs open in the focused pane's side dock, when
  // the layout gives panes one.
  const singleTabLeaf = useStableEvent(() =>
    getSessionTabMode() === 'single' && sideDocks.workbenchSideLayout.layout.right.length > 0
      ? paneWorkspace.now().focusedLeafId
      : ''
  );
  // Runs on a quick fix or a history step, after this render bound the guard.
  const openInSingleTabDock = useStableEvent((project: string, rel: string, line?: number, accessToken?: string) => {
    const leafId = singleTabLeaf();
    if (leafId) sideFileGuardRef.current?.openFileInSideDock(leafId, project, rel, line, accessToken);
    return Boolean(leafId);
  });

  const {
    fileReveal,
    latestEditorLocation,
    editorNavigationHistory,
    openFileTab: openFileTabRaw,
    openProblemQuickFix,
    navigateEditorHistory,
  } = useEditorNavigation({
    setTabs,
    openSelectionInFocusedPane: paneWorkspace.openInFocused,
    navigationHistory: nav.navigationHistory,
    openSession,
    sessionAvailable,
    sessionOnScreen,
    openInSideDock: openInSingleTabDock,
  });
  // Every main-tab open passes the side-file guard (bound below).
  const { sideFileGuardRef, openFileTab, openFileInSideDock, openPreviewToSide } =
    useSideFileGuardOpeners(openFileTabRaw);

  const {
    openStudioTab,
    focusStudioTab,
    focusConversationTab,
    openTerminalTab,
    dockOpenFile,
    dockOpenFileAt,
    dockOpenDiff,
    dockOpenPullRequest,
    dockOpenLeadSession,
    dockOpenAgentSession,
    dockPeekAgentSession,
    openAgentSessionPanelAsTab,
    chooseFileTab,
    openDroppedPaths,
  } = useAppTabActions({
    paneWorkspace,
    setTabs,
    closeSidebarPanels: shellPanels.closeSidebarPanels,
    setSessionSideSurface,
    paneSideDocks,
    closePaneRightRegion,
    showTerminalInSidePanel: sideDocks.sideViewPlaces.showTerminalInSidePanel,
    sessionPaneSurfaces,
    openFileTab,
    openSession,
    activeProjectPath,
    openQuickOpen: () => setQuickAccessMode('files'),
    sessions: nav.sessions,
    singleTabLeaf,
  });

  const { focusPaneTypingSurface, navigateTab } = usePaneTabNavigation({
    focusedLeafId: paneWorkspace.focusedLeafId,
    activeTabKey,
    openSelectionInFocusedPane: paneWorkspace.openInFocused,
    setComposerFocusRequest,
    startTask,
    startProject,
    openSession,
  });
  const {
    askEdits,
    cancelPendingTabClose,
    changePanes,
    closeSessions,
    closeTab,
    confirmSideFileExit,
    discardAndClosePendingTab,
    openOverShownView,
    pendingUnsavedClose,
    saveAndClosePendingTab,
    unsavedCloseBusy,
    unsavedCloseError,
  } = usePaneTabClose({
    paneWorkspace,
    paneSideDocks,
    dirtyFileKeys,
    editorSaveHandles,
    handleFileDirty,
    setTabs,
    pendingConversationHandoff,
    setConversationHandoff,
    openSession,
    navigateTab,
    selectionRef,
    viewedSessionRef,
    unreadViewedSessionRef,
    setSelection,
    setRequestedSessionId,
    setComposerFocusRequest,
    lastSessionStorageKey: LAST_SESSION_KEY,
    forgetDraftName: nav.forgetDraftName,
  });
  shell.paneDockAnswers.current.changePanes = changePanes;
  const sideFileGuard = bindAppFrameSideFileGuard({
    sideFileGuardRef,
    paneSideDocks,
    paneWorkspace,
    dirtyFileKeys,
    handleFileDirty,
    askEdits,
    confirmSideFileExit,
    openFileTabRaw,
    singleTabLeaf,
  });
  // What the sidebar and the new-task shortcuts open takes the place of a view in front.
  const openSessionInPlace = useStableEvent(async (sessionId: string, force?: boolean, title?: string) => {
    if (focusTabWindow({ kind: 'session', id: sessionId })) return;
    openOverShownView(
      navigationKey({ kind: 'session', id: sessionId }),
      () => void openSession(sessionId, force, title)
    );
  });
  const startTaskInPlace = useStableEvent((...task: Parameters<typeof startTask>) =>
    openOverShownView(task[0] ? navigationKey(task[0]) : '', () => startTask(...task))
  );

  return {
    fileReveal,
    latestEditorLocation,
    editorNavigationHistory,
    openProblemQuickFix,
    navigateEditorHistory,
    openFileTab,
    openFileInSideDock,
    openPreviewToSide,
    openStudioTab,
    focusStudioTab,
    focusConversationTab,
    openTerminalTab,
    dockOpenFile,
    dockOpenFileAt,
    dockOpenDiff,
    dockOpenPullRequest,
    dockOpenLeadSession,
    dockOpenAgentSession,
    dockPeekAgentSession,
    openAgentSessionPanelAsTab,
    chooseFileTab,
    openDroppedPaths,
    focusPaneTypingSurface,
    navigateTab,
    openOverShownView,
    openSessionInPlace,
    startTaskInPlace,
    askEdits,
    cancelPendingTabClose,
    closeSessions,
    closeTab,
    discardAndClosePendingTab,
    pendingUnsavedClose,
    saveAndClosePendingTab,
    unsavedCloseBusy,
    unsavedCloseError,
    sideFileGuard,
  };
}

export type AppTabWorkflow = ReturnType<typeof useAppTabWorkflow>;
