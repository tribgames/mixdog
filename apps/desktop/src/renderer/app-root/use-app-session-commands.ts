import { useCallback, useEffect } from 'react';
import { OPEN_CONNECTION_SETTINGS_EVENT } from '../remote-claim-events';
import { OPEN_CONNECTORS_EVENT } from '../connector-connect';
import { OPEN_AUTH_SETTINGS_EVENT } from '../open-auth-settings-event';
import { OPEN_PROVIDER_SETTINGS_EVENT } from '../open-provider-settings-event';
import {
  IMPORT_CATALOGS_CHANGED_EVENT,
  OPEN_IMPORTED_SESSION_EVENT,
  type OpenImportedSessionDetail,
} from '../import-conversation-events';
import { startImportJobStore } from '../import-job-store';
import { prepareSessionOpen } from '../session-open-intent';
import { createProjectActions } from '../app-project-actions';
import { useAppSessionActions } from '../use-app-session-actions';
import { closeSessionPaneTabs } from '../session-tab-cleanup';
import { focusOpenNotificationSession } from '../desktop-notification-navigation';
import { beginProjectNavigation, useAppSessionOpen } from '../app-shell-session-open';
import { useAppSettingsRouter } from './use-app-settings-router';
import { LAST_SESSION_KEY } from './use-app-task-lifecycle';
import type { AppWorkspaceShell } from './use-app-workspace-shell';
import type { AppNavigationShell } from './use-app-navigation-shell';
import type { AppSessionLifecycle } from './use-app-session-lifecycle';

function useOpenSettingsOnEvent(
  eventName: string,
  section: Parameters<ReturnType<typeof useAppSettingsRouter>['openSettings']>[0],
  openSettings: ReturnType<typeof useAppSettingsRouter>['openSettings']
) {
  useEffect(() => {
    const open = () => openSettings(section);
    window.addEventListener(eventName, open);
    return () => window.removeEventListener(eventName, open);
  }, [eventName, section, openSettings]);
}

/** Project and session commands, session opening and the Settings router. */
export function useAppSessionCommands(
  shell: AppWorkspaceShell,
  nav: AppNavigationShell,
  lifecycle: AppSessionLifecycle
) {
  const {
    projectCatalog,
    applySnapshot,
    setError,
    sessionPaneSurfaces,
    shellPanels,
    sideDocks,
    setExtensionsSection,
    focusedLeafIdRef,
    snapshot,
    paneLeavesRef,
    paneWorkspace,
  } = shell;
  const closePaneTab = paneWorkspace.closeTabByKey;
  const { projects, refreshProjects } = projectCatalog;
  const { releaseDeletedSessionSurfaces } = sessionPaneSurfaces;
  const {
    invoke,
    closeSidebarForNavigation,
    refreshSessions,
    navigationEpoch,
    sessions,
    setSessions,
    pendingSessionRenames,
    pendingSessionArchives,
    pendingSessionDeletes,
    invalidateSessionListings,
    setRequestedSessionId,
    openSessionRef,
    activatePaneSurfaceRef,
    subscribeSessionsRemoved,
    selectionRef,
    viewedSessionRef,
    unreadViewedSessionRef,
    setSelection,
  } = nav;
  const { tabs, setTabs, activateSelection, synchronizeActualHost, finishPendingConversationHandoff } =
    lifecycle.taskLifecycle;

  const refreshSessionsBestEffort = useCallback(() => {
    void refreshSessions().catch(() => undefined);
  }, [refreshSessions]);

  // Project navigation and registry edits: app-project-actions.ts.
  const { startProject, renameProject, removeProject, openProjectInExplorer } = createProjectActions({
    projects,
    invoke,
    applySnapshot,
    activateSelection,
    synchronizeActualHost,
    closeSidebarForNavigation,
    refreshProjects,
    refreshSessionsBestEffort,
    beginNavigation: () => beginProjectNavigation(navigationEpoch, setRequestedSessionId),
  });
  const closeSessionTabs = useCallback(
    (sessionId: string) =>
      closeSessionPaneTabs(sessionId, paneLeavesRef.current, focusedLeafIdRef.current, tabs, setTabs, closePaneTab),
    [paneLeavesRef, focusedLeafIdRef, tabs, setTabs, closePaneTab]
  );
  const { renameSession, archiveSession, favoriteSession, moveSessionToProject, deleteSession } = useAppSessionActions({
    sessions,
    setSessions,
    tabs,
    setTabs,
    setError,
    refreshSessions,
    pendingRenames: pendingSessionRenames,
    pendingArchives: pendingSessionArchives,
    pendingDeletes: pendingSessionDeletes,
    invalidateSessionListings,
    applySnapshot,
    activateSelection,
    onSessionDeleted: releaseDeletedSessionSurfaces,
    closeSessionTabs,
    openSession: (sessionId) => openSessionRef.current(sessionId),
    navigationEpoch,
    setRequestedSessionId,
    subscribeSessionsRemoved,
    selectionRef,
    viewedSessionRef,
    unreadViewedSessionRef,
    setSelection,
    lastSessionStorageKey: LAST_SESSION_KEY,
  });

  const { openSession } = useAppSessionOpen({
    navigationEpoch,
    focusedLeafIdRef,
    dockOpen: sideDocks.sessionDockOpen,
    closeSidebarForNavigation,
    setRequestedSessionId,
    sessions,
    tabs,
    finishPendingConversationHandoff,
    activateSelection,
  });
  openSessionRef.current = openSession;
  const prefetchSession = useCallback((sessionId: string) => prepareSessionOpen(sessionId), []);
  const { openSettings } = useAppSettingsRouter({
    ...shellPanels,
    ...sideDocks,
    setExtensionsSection,
    focusSession: (sessionId) =>
      void focusOpenNotificationSession(paneWorkspace, sessionId, (selection) =>
        activatePaneSurfaceRef.current(selection)
      ),
    sessionId: snapshot.sessionId,
    setupUiRequest: snapshot.setupUiRequest,
    setupChanged: snapshot.setupChanged,
  });
  // A remote window's PC menu asks this window for Settings → Connection.
  useEffect(
    () => window.mixdogDesktop?.subscribeShowConnectionSettings?.(() => openSettings('connection')),
    [openSettings]
  );
  // The representative bot overlay's menu asks for Settings → Bots.
  useEffect(() => window.mixdogDesktop?.subscribeDesktopPetOpenSettings?.(() => openSettings('bots')), [openSettings]);

  // The title-bar PC menu and the "a device is asking to connect" notice open
  // the page (with the dialog they asked for).
  useOpenSettingsOnEvent(OPEN_CONNECTION_SETTINGS_EVENT, 'connection', openSettings);
  // The Agents pane's 커넥터 pill and a chat connect card open Extensions → 커넥터.
  useOpenSettingsOnEvent(OPEN_CONNECTORS_EVENT, 'mcp', openSettings);
  // The browser pane's ⋯ "로그인 유지 중인 사이트" opens Settings › 인증 관리.
  useOpenSettingsOnEvent(OPEN_AUTH_SETTINGS_EVENT, 'auth', openSettings);
  // Studio's "no provider" notice opens Settings › Providers.
  useOpenSettingsOnEvent(OPEN_PROVIDER_SETTINGS_EVENT, 'providers', openSettings);

  const { setSettingsOpen } = shellPanels;
  // Batch imports register their projects; refresh both catalogs, leaving the active chat alone.
  useEffect(() => {
    startImportJobStore();
    const refresh = () => {
      refreshSessionsBestEffort();
      void Promise.resolve(refreshProjects()).catch(() => undefined);
    };
    window.addEventListener(IMPORT_CATALOGS_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(IMPORT_CATALOGS_CHANGED_EVENT, refresh);
  }, [refreshProjects, refreshSessionsBestEffort]);
  // A finished single import: refresh the catalog, then open it like any other
  // existing session (no prompt is submitted).
  useEffect(() => {
    const open = (event: Event) => {
      const detail = (event as CustomEvent<OpenImportedSessionDetail>).detail;
      if (!detail?.sessionId) return;
      setSettingsOpen(false);
      void refreshSessions()
        .catch(() => undefined)
        .then(() => openSessionRef.current(detail.sessionId));
    };
    window.addEventListener(OPEN_IMPORTED_SESSION_EVENT, open);
    return () => window.removeEventListener(OPEN_IMPORTED_SESSION_EVENT, open);
  }, [openSessionRef, refreshSessions, setSettingsOpen]);

  return {
    startProject,
    renameProject,
    removeProject,
    openProjectInExplorer,
    renameSession,
    archiveSession,
    favoriteSession,
    moveSessionToProject,
    deleteSession,
    openSession,
    prefetchSession,
    openSettings,
  };
}

export type AppSessionCommands = ReturnType<typeof useAppSessionCommands>;
