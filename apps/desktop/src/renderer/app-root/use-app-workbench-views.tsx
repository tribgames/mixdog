import type React from 'react';
import { useEffect, useMemo } from 'react';
import { agentIdOfHomeSession } from '../../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import type { DesktopProjectSummary, DesktopWorkspaceFolder } from '../../shared/contract';
import { SessionSidebar, type NavigationSelection } from '../navigation';
import { paneActiveSelection, type PaneLeaf } from '../pane-layout';
import { navigationKey } from '../text-format';
import { useStableEvent } from '../use-stable-event';
import type { usePaneWorkspace } from '../pane-workspace-state';
import { DEFAULT_SIDEBAR_VIEW_ORDER } from '../sidebar-view-layout';
import type { SidebarPanelKey } from '../app-shell-components';
import { requestPaneDockClose } from '../pane-dock-chrome';
import type { SessionDiffPane as SessionDiffPaneComponent } from '../SessionDiffPane';
import type { ServerPortsPanel as ServerPortsPanelComponent } from '../ServerPortsPanel';
import { deferredModule, useDeferredModule } from '../deferred-module';
import {
  agentRoomPanelModule,
  routinesPaneModule,
  serverPortsPanelModule,
  sessionDiffPaneModule,
  visualizePaneModule,
} from '../first-screen-deferred';
import type { RoutinesPane as RoutinesPaneComponent } from '../RoutinesPane';
import type { AgentRoomPanel as AgentRoomPanelComponent } from '../AgentRoomPanel';
import type { VisualizePane as VisualizePaneComponent } from '../VisualizePane';
import { DesktopLoadingSurface } from '../RendererRecovery';
import { AgentSessionPanel } from '../AgentSessionPanel';
import { prefetchDiffView } from '../lazy-widgets';
import { SnapshotUtilityDock } from '../app-snapshot-views';
import type { DesktopSnapshotStore } from '../desktop-snapshot-store';
import type { Snapshot } from '../desktop-types';
import type { UtilityDockTab } from '../UtilityDock';
import { sidebarDiffColumnAvailable } from '../sidebar-diff-column';
import { SideUsageSlot } from '../side-usage-slot';
import type { SourceControlDiffRequest } from '../SourceControlDock';
import type { PullRequestOpenHandler } from '../PullRequestsPane';
import { useAppDockWarmup } from '../use-app-boot';
import { renderPaneSideDockView, sideFileEditorKept } from '../app-shell-side-dock';
import { renderPaneProblemsView } from '../app-shell-pane-problems';
import type { WorkbenchSide, WorkbenchSideTitleDragProps, WorkbenchSideViewId } from '../workbench-side-view-layout';
import type { useAppSideDocks } from '../use-app-side-docks';
import type { useSessionPaneSurfaces } from '../use-session-pane-surfaces';
import type { createAppSideViewDescriptors } from '../app-side-view-descriptors';
import type { DraftPanePrefs } from '../use-draft-pane-preferences';
import type { useAppShellPanels } from '../use-app-shell-panels';
import type { useSessionCatalog } from '../app-session-catalog';
import type { useSideViewReordering } from '../app-shell-side-views';
import type { useEditorNavigation } from '../use-editor-navigation';
import type { createSideFileGuard } from '../side-file-guard';
import { WorkbenchProblemsPane } from '../WorkbenchProblems';
import type { EditorSaveHandle } from '../use-pane-tab-close';
import { cleanDiffTarget, sessionChangesCwd, sessionOwnsWorkspace } from './workspace-targets';
import { useSessionLaneSelector } from '../session-lane-store';
import { showErrorToast } from '../desktop-toasts';
import { t } from '../i18n';
import { resolveLocalLink } from '../local-link-resolver';
import { useSessionDiffTurnLifetime } from '../session-diff-focus';
import { SessionDiffLoadingShell } from '../session-diff-chrome';
import { isAbsolutePath } from '../session-diff-model';
import { sideFileKey } from '../side-file-tabs';
import { closingDrawerFirst } from './drawer-navigation';
import type { StudioPanel as StudioPanelComponent } from '../StudioPanel';

const studioPanelModule = deferredModule(() => import('../StudioPanel'));

function StudioPanel(props: React.ComponentProps<typeof StudioPanelComponent>) {
  const module = useDeferredModule(studioPanelModule, { load: props.active });
  return module ? <module.StudioPanel {...props} /> : <DesktopLoadingSurface label={t('Loading view…')} />;
}

function VisualizePane(props: React.ComponentProps<typeof VisualizePaneComponent>) {
  const module = useDeferredModule(visualizePaneModule);
  return module ? <module.VisualizePane {...props} /> : null;
}

const selectLaneCwd = (lane: Snapshot | null) => lane?.cwd;

// The Changes and Ports views are side views no first screen shows: their
// chunks load on first mount (or from the idle lane), behind the shared
// delayed loading surface, which a warm or local load never shows.
function SessionDiffPane({
  ownsWorkspace,
  ...props
}: React.ComponentProps<typeof SessionDiffPaneComponent> & { ownsWorkspace: boolean }) {
  const module = useDeferredModule(sessionDiffPaneModule, { bootSurface: props.active ? 'session-diff' : undefined });
  // Also while the module loads: a turn asked for and left before the pane mounted ends with this view.
  useSessionDiffTurnLifetime(props.sessionId, props.active);
  const laneCwd = useSessionLaneSelector(ownsWorkspace ? props.sessionId : '', selectLaneCwd);
  const cwd = sessionChangesCwd(ownsWorkspace, laneCwd, props.cwd ?? '');
  const loading = (
    <SessionDiffLoadingShell headerControlsExternal={props.headerControlsExternal} onClose={props.onClose} />
  );
  return module ? <module.SessionDiffPane {...props} cwd={cwd} /> : loading;
}

function RoutinesPane(props: React.ComponentProps<typeof RoutinesPaneComponent> & { leafId?: string }) {
  const module = useDeferredModule(routinesPaneModule, { bootSurface: props.active ? 'routines' : undefined });
  // The home thread's agent panel: 프로필 · 루틴.
  return module ? <module.AgentPanel {...props} /> : <DesktopLoadingSurface label={t('Loading view…')} />;
}

function AgentRoomPanel(props: React.ComponentProps<typeof AgentRoomPanelComponent>) {
  const module = useDeferredModule(agentRoomPanelModule);
  return module ? <module.AgentRoomPanel {...props} /> : <DesktopLoadingSurface label={t('Loading view…')} />;
}

function ServerPortsPanel(props: React.ComponentProps<typeof ServerPortsPanelComponent>) {
  const module = useDeferredModule(serverPortsPanelModule, { bootSurface: props.active ? 'server-ports' : undefined });
  return module ? <module.ServerPortsPanel {...props} /> : <DesktopLoadingSurface label={t('Loading view…')} />;
}

export interface UseAppWorkbenchViewsOptions {
  sessions: ReturnType<typeof useSessionCatalog>['sessions'];
  sessionCatalogReady: boolean;
  projects: readonly DesktopProjectSummary[];
  sidebarNewProjectTask: (projectPath: string) => void;
  sidebarOpenSessionInSplit: (sessionId: string, title: string) => void;
  sidebarInheritSession: (sessionId: string) => void;
  sidebarRenameProject: (projectPath: string, alias: string) => void;
  sidebarRevealProject?: (projectPath: string) => void;
  sidebarOpenProjectSettings: (projectPath: string) => void;
  sidebarAddProject: (onAdded?: (projectPath: string) => void) => void;
  revealedProject: { path: string; nonce: number };
  workingSessionIds: ReadonlySet<string>;
  unreadSessionIds: ReadonlySet<string>;
  sidebarSelection: NavigationSelection;
  sidebarNewTask: () => void;
  sidebarNewStudio: () => void;
  /** A Studio panel row (a board, or "전체"): Studio comes forward showing it. */
  sidebarShowStudio: () => void;
  prefetchSession: (sessionId: string) => Promise<boolean>;
  sidebarResumeSession: (sessionId: string) => void;
  renameSession: (sessionId: string, title: string) => Promise<void>;
  archiveSession: (sessionId: string, archived: boolean) => Promise<void>;
  favoriteSession: (sessionId: string, favorite: boolean) => Promise<void>;
  moveSessionToProject: (sessionId: string, projectPath: string) => Promise<void>;
  deleteSession: (sessionId: string) => Promise<void>;

  sideViewDescriptors: ReturnType<typeof createAppSideViewDescriptors>;
  renderSidebarPanel: (id: SidebarPanelKey, active: boolean) => React.ReactNode;
  /** Rail destinations the idle lane pre-mounted (use-app-shell-panels). */
  mountedSidebarPanels: ReadonlySet<string>;

  snapshotStore: DesktopSnapshotStore;
  quickAccessProjectPath: string;
  workbenchWorkspace: { workspace: { folders: Array<{ path: string }> } };
  selectToolProject: (path: string) => void;

  dockOpenFile: (project: string, rel: string, mode?: 'preview' | 'pinned') => void;
  dockOpenFileAt: (
    project: string,
    rel: string,
    line?: number,
    accessToken?: string,
    preview?: boolean,
    mode?: 'preview' | 'pinned'
  ) => void;
  dockOpenDiff: (project: string, rel: string, request: SourceControlDiffRequest) => void;
  dockOpenPullRequest: PullRequestOpenHandler;
  dockOpenLeadSession: (sessionId: string) => void;
  dockOpenAgentSession: (sessionId: string, title: string, ownerSessionId: string, replaceKey?: string) => void;
  /** An Agents sub-agent row: its conversation in the chat's side panel. */
  dockPeekAgentSession?: (sessionId: string, title: string, ownerSessionId: string) => void;
  /** The side panel's "Open in tab": its sub-agent moves to the focused pane. */
  openAgentSessionPanelAsTab?: (hostSessionId: string) => void;
  /** The pane conversation renderer (app-conversation-pane-renderer); the
   *  agent session view draws its sub-agent with it. */
  renderSessionConversation?: (
    selection: NavigationSelection,
    focused: boolean,
    focusPane: () => void,
    leafId: string,
    warm: boolean,
    visible: boolean,
    heldSnapshot: Snapshot | null,
    /** False: a conversation drawn in the dock, never in the pane's session panel. */
    paneOwned: boolean
  ) => React.ReactNode;
  /** Phone drawer close (no-op on wide layouts); left-drawer results close it. */
  closeSidebarForNavigation?: () => void;
  renameProjectEntry: (projectPath: string, relPath: string, newName: string) => Promise<void>;
  moveProjectEntry?: (projectPath: string, relPath: string, targetDirRel: string) => Promise<void>;

  paneSideDocks: ReturnType<typeof useAppSideDocks>['paneSideDocks'];
  setSidebarDiff: ReturnType<typeof useAppSideDocks>['setSidebarDiff'];

  registeredProjectPath: (path: string) => string;
  resolvedDraftPrefsFor: (draftKey: string) => DraftPanePrefs;

  paneWorkspace: ReturnType<typeof usePaneWorkspace>;
  sessionPaneSurfaces: ReturnType<typeof useSessionPaneSurfaces>;
  workbenchSideLayout: ReturnType<typeof useAppSideDocks>['workbenchSideLayout'];
  sideViewPlaces: ReturnType<typeof useAppSideDocks>['sideViewPlaces'];
  closePaneRightRegion: ReturnType<typeof useAppSideDocks>['closePaneRightRegion'];
  selectWorkbenchSideView: (viewId: WorkbenchSideViewId) => void;
  moveWorkbenchSideGroup: ReturnType<typeof useSideViewReordering>['moveWorkbenchSideGroup'];
  moveWorkbenchSideView: ReturnType<typeof useSideViewReordering>['moveWorkbenchSideView'];
  openFileTab: (project: string, rel: string, line?: number) => void;
  sideFileGuard: ReturnType<typeof createSideFileGuard>;
  handleFileDirty: (key: string, dirty: boolean) => void;
  registerEditorSaveHandle: (key: string, save: EditorSaveHandle | null, released?: EditorSaveHandle) => void;

  desktopBootReady: boolean;

  bottomPanel: ReturnType<typeof useAppShellPanels>['bottomPanel'];
  problemsFilter: ReturnType<typeof useAppShellPanels>['problemsFilter'];
  setProblemsFilter: ReturnType<typeof useAppShellPanels>['setProblemsFilter'];
  problemsCollapseNonce: number;
  setProblemsCollapseNonce: React.Dispatch<React.SetStateAction<number>>;
  openProblemQuickFix: ReturnType<typeof useEditorNavigation>['openProblemQuickFix'];
}

// A Changes-pane file opens as a (pinned) tab of the pane's own side dock.
// Project files are already relative; a file outside the project resolves
// through the same absolute-path route chat file links use (one-off grant).
function openSessionDiffFile(
  sideFileGuard: UseAppWorkbenchViewsOptions['sideFileGuard'],
  leafId: string,
  projectPath: string,
  sessionId: string,
  path: string
): void {
  const open = (project: string, rel: string, accessToken?: string) =>
    sideFileGuard.openFileInSideDock(leafId, project, rel, undefined, accessToken, undefined, undefined, true);
  if (!isAbsolutePath(path) && projectPath) {
    open(projectPath, path);
    return;
  }
  resolveLocalLink(projectPath, path, sessionId)
    .then((target) => {
      if (!target.directory) open(target.project, target.path, target.accessToken);
    })
    .catch((error: unknown) => {
      showErrorToast(t('Unable to open file'), error);
    });
}

// A bot tab turning active warms its profile panel's data (and chunk), so
// opening the panel paints the stored profile in its first frame.
function usePrefetchActiveBotProfile(focusedLeaf: PaneLeaf | undefined) {
  const selection = focusedLeaf ? paneActiveSelection(focusedLeaf) : null;
  const botSessionId = selection?.kind === 'session' && agentIdOfHomeSession(selection.id) ? selection.id : '';
  useEffect(() => {
    if (!botSessionId) return;
    void routinesPaneModule
      .load()
      .then((module) => module.prefetchAgentProfile(window.mixdogDesktop, botSessionId))
      .catch(() => {});
  }, [botSessionId]);
}

// Sub-agents a pane's side panel shows: their lanes are registered like a
// pane's own session, so the panel streams live.
function agentPanelSessionIds(
  leaves: readonly PaneLeaf[],
  surfaces: UseAppWorkbenchViewsOptions['sessionPaneSurfaces']
): string[] {
  return leaves.flatMap((leaf) => {
    const selection = paneActiveSelection(leaf);
    if (selection?.kind !== 'session') return [];
    if (surfaces.sessionPanelViews.get(selection.id) !== 'agent-session') return [];
    const target = surfaces.agentSessionPanels.get(selection.id);
    return target ? [target.sessionId] : [];
  });
}

export function useAppWorkbenchViews({
  sessions,
  sessionCatalogReady,
  projects,
  sidebarNewProjectTask,
  sidebarOpenSessionInSplit,
  sidebarInheritSession,
  sidebarRenameProject,
  sidebarRevealProject,
  sidebarOpenProjectSettings,
  sidebarAddProject,
  revealedProject,
  workingSessionIds,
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
  sideViewDescriptors,
  renderSidebarPanel,
  mountedSidebarPanels,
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
  moveWorkbenchSideGroup,
  moveWorkbenchSideView,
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
}: UseAppWorkbenchViewsOptions) {
  // A bot or room row in the Sessions sidebar opens its chat as a tab and the
  // Sessions view stays, on the phone too; there the drawer closes first so
  // the chat is visible, and reopening it shows Sessions as it was left.
  const sidebarOpenAgent = useStableEvent((sessionId: string, title: string) =>
    closingDrawerFirst(closeSidebarForNavigation, dockOpenAgentSession)(sessionId, title, sessionId)
  );
  const renderWorkbenchSideView = (
    side: WorkbenchSide | 'panel',
    id: WorkbenchSideViewId,
    active: boolean,
    titleDragProps: WorkbenchSideTitleDragProps,
    pane?: {
      leafId: string;
      projectPath: string;
      sessionId: string;
      prewarm?: boolean;
    }
  ): React.ReactNode => {
    const sessionSidebarProps = {
      open: active,
      panelTitleDragProps: titleDragProps,
      sessions,
      sessionsReady: sessionCatalogReady,
      projects,
      onNewProjectTask: sidebarNewProjectTask,
      onOpenSessionInSplit: sidebarOpenSessionInSplit,
      onInheritSession: sidebarInheritSession,
      onRenameProject: sidebarRenameProject,
      onRevealProject: sidebarRevealProject,
      onOpenProjectSettings: sidebarOpenProjectSettings,
      onAddProject: sidebarAddProject,
      revealedProject,
      workingSessionIds,
      unreadSessionIds,
      selection: sidebarSelection,
      onNewTask: sidebarNewTask,
      onNewStudio: sidebarNewStudio,
      onPrefetchSession: window.mixdogDesktop?.prefetchSession ? prefetchSession : undefined,
      onResumeSession: sidebarResumeSession,
      onOpenAgent: sidebarOpenAgent,
      onRenameSession: renameSession,
      onArchiveSession: archiveSession,
      onFavoriteSession: favoriteSession,
      onMoveSessionToProject: moveSessionToProject,
      onDeleteSession: deleteSession,
    };
    if (id === 'usage') return <SideUsageSlot active={active} />;
    if (id === 'sessions') return <SessionSidebar {...sessionSidebarProps} />;
    const sidebarPanel = (body: React.ReactNode) => (
      <SessionSidebar {...sessionSidebarProps} panelActive panelTitle={sideViewDescriptors.get(id)?.label}>
        {body}
      </SessionSidebar>
    );
    if (id === 'studio') return sidebarPanel(<StudioPanel active={active} onShowStudio={sidebarShowStudio} />);
    if (DEFAULT_SIDEBAR_VIEW_ORDER.includes(id as SidebarPanelKey)) {
      return sidebarPanel(renderSidebarPanel(id as SidebarPanelKey, active));
    }
    if (id === 'ports') return sidebarPanel(<ServerPortsPanel active={active} />);
    if (id === 'session-diff') {
      if (!pane) return null;
      const sessionId = pane.sessionId;
      // Only this session's own file tabs: another tab's stay with it.
      const dockEntry = paneSideDocks.entryFor(pane.leafId);
      const sideFiles = dockEntry.owner === sessionId ? (dockEntry.files ?? []) : [];
      const ownsWorkspace = sessionOwnsWorkspace(sessions, registeredProjectPath, sessionId);
      return (
        <SessionDiffPane
          sessionId={sessionId}
          active={active}
          paneKey={pane.leafId}
          ownsWorkspace={ownsWorkspace}
          cwd={pane.projectPath}
          onClose={() => requestPaneDockClose('session-diff')}
          onOpenFile={(path) =>
            // Its own folder's files resolve through the session, as chat links do.
            openSessionDiffFile(sideFileGuard, pane.leafId, ownsWorkspace ? '' : pane.projectPath, sessionId, path)
          }
          fileTabs={{
            tabs: sideFiles.map((file) => ({
              key: sideFileKey(file),
              name: file.rel.split('/').at(-1) ?? file.rel,
              title: file.rel,
            })),
            onSelect: (key) => paneSideDocks.activateFile(pane.leafId, key),
            onClose: (key) => sideFileGuard.closeSideFileTab(pane.leafId, key),
          }}
        />
      );
    }
    if (id === 'routines') {
      if (!pane) return null;
      // The dock draws this panel view's header (title + fold X).
      return <RoutinesPane sessionId={pane.sessionId} active={active} leafId={pane.leafId} />;
    }
    if (id === 'room') {
      if (!pane) return null;
      return <AgentRoomPanel sessionId={pane.sessionId} active={active} leafId={pane.leafId} />;
    }
    if (id === 'visualize') {
      if (!pane) return null;
      return (
        <VisualizePane
          key={pane.sessionId}
          sessionId={pane.sessionId}
          active={active}
          onClose={() => requestPaneDockClose('visualize')}
        />
      );
    }
    if (id === 'agent-session') {
      const target = pane ? sessionPaneSurfaces.agentSessionPanels.get(pane.sessionId) : undefined;
      if (!pane || !target || !renderSessionConversation) return null;
      const hostSessionId = pane.sessionId;
      return (
        <AgentSessionPanel
          key={target.sessionId}
          target={target}
          active={active}
          heldLanes={sessionPaneSurfaces.heldAgentLanes}
          renderConversation={(sessionId, title, held) =>
            renderSessionConversation(
              { kind: 'session', id: sessionId, ...(title ? { title } : {}) },
              false,
              () => paneWorkspace.focusLeaf(pane.leafId),
              pane.leafId,
              true,
              active,
              held,
              false
            )
          }
          onOpenAsTab={() => openAgentSessionPanelAsTab?.(hostSessionId)}
          onClose={() => requestPaneDockClose('agent-session', hostSessionId)}
        />
      );
    }
    // Session-owned surfaces render in the pane dock's persistent stack.
    if (id === 'browser' || id === 'terminal' || id === 'files') return null;
    const tab = id as UtilityDockTab;
    // A result opened from the left drawer closes it on the phone so the
    // result is visible; the pane's own right dock is unchanged.
    const closeDrawer = side === 'left' && !pane ? closeSidebarForNavigation : undefined;
    // Search's file tree reveals the editor of the pane this view serves.
    const dockLeaf = paneWorkspace.leaves.find((leaf) => leaf.id === (pane?.leafId ?? paneWorkspace.focusedLeafId));
    const dockSelection = dockLeaf ? paneActiveSelection(dockLeaf) : null;
    return (
      <SnapshotUtilityDock
        snapshotStore={snapshotStore}
        hidden={!active}
        // A drawer page mounts its body hidden once the idle lane has
        // pre-mounted it (use-app-boot), so its first visit only reveals it.
        prewarm={pane ? Boolean(pane.prewarm) : mountedSidebarPanels.has(id)}
        open={active}
        tab={tab}
        showTitle={!pane}
        title={sideViewDescriptors.get(id)?.label}
        titleDragProps={titleDragProps}
        sessions={sessions}
        sessionsReady={sessionCatalogReady}
        selectedSessionId={sidebarSelection.kind === 'session' ? sidebarSelection.id : ''}
        unreadSessionIds={unreadSessionIds}
        onPrefetchSession={prefetchSession}
        projectPath={pane?.projectPath || quickAccessProjectPath}
        workspaceFolders={workbenchWorkspace.workspace.folders as DesktopWorkspaceFolder[]}
        onSelectProject={selectToolProject}
        metricSurface={side === 'left' ? 'sidebar' : 'dock'}
        entering
        contentReady
        onOpenFile={closingDrawerFirst(closeDrawer, dockOpenFile)}
        onOpenFileAt={closingDrawerFirst(closeDrawer, dockOpenFileAt)}
        activeFileKey={dockSelection?.kind === 'file' ? navigationKey(dockSelection) : ''}
        onRenameProjectEntry={renameProjectEntry}
        onMoveProjectEntry={moveProjectEntry}
        onOpenDiff={
          pane
            ? (project, rel, request) => {
                void prefetchDiffView().catch(() => {});
                paneSideDocks.openDiff(pane.leafId, project, rel, request);
              }
            : (project, rel, request) => {
                const target = cleanDiffTarget(project, rel);
                if (!target) return;
                // The column stands beside the left sidebar; from the side panel a diff opens as the dock's do.
                if (side === 'panel' || !sidebarDiffColumnAvailable()) {
                  closingDrawerFirst(closeDrawer, dockOpenDiff)(project, rel, request);
                  return;
                }
                void prefetchDiffView().catch(() => {});
                setSidebarDiff({
                  view: id,
                  diff: { kind: 'diff', ...target, ...request },
                });
              }
        }
        onOpenPullRequest={closingDrawerFirst(closeDrawer, dockOpenPullRequest)}
        onOpenLeadSession={closingDrawerFirst(closeDrawer, dockOpenLeadSession)}
        onOpenAgentSession={closingDrawerFirst(closeDrawer, dockOpenAgentSession)}
        onPeekAgentSession={dockPeekAgentSession && closingDrawerFirst(closeDrawer, dockPeekAgentSession)}
        onRenameSession={renameSession}
      />
    );
  };

  const paneProjectPathFor = (leaf: PaneLeaf): string => {
    const active = paneActiveSelection(leaf);
    if (active?.kind === 'session') {
      const row = sessions.find((session) => session?.id === active.id);
      const registered = registeredProjectPath(String(row?.projectPath || ''));
      if (registered) return registered;
    }
    if (active?.kind === 'file' && active.project) return active.project;
    if (active?.kind === 'new') {
      const prefs = resolvedDraftPrefsFor(active.draftId || 'default');
      if (prefs.projectPath) return prefs.projectPath;
    }
    return quickAccessProjectPath;
  };

  const focusedPaneForDockPrewarm = paneWorkspace.leaves.find((leaf) => leaf.id === paneWorkspace.focusedLeafId);
  const focusedPaneDockProjectPath = focusedPaneForDockPrewarm
    ? paneProjectPathFor(focusedPaneForDockPrewarm)
    : quickAccessProjectPath;
  const dockBodyWarm = useAppDockWarmup(desktopBootReady, focusedPaneDockProjectPath);
  usePrefetchActiveBotProfile(focusedPaneForDockPrewarm);
  const dockSessionIds = agentPanelSessionIds(paneWorkspace.leaves, sessionPaneSurfaces);

  const renderPaneSideDock = (leaf: PaneLeaf, focused: boolean, presentedLeaf?: PaneLeaf) =>
    renderPaneSideDockView(
      leaf,
      focused,
      {
        paneWorkspace,
        paneSideDocks,
        sessionSurfaces: sessionPaneSurfaces,
        workbenchSideLayout,
        sideViewPlaces,
        sideViewDescriptors,
        dockBodyWarm,
        closePaneRightRegion,
        selectWorkbenchSideView,
        moveWorkbenchSideGroup,
        moveWorkbenchSideView,
        openFileTab,
        sideFileGuard,
        renameProjectEntry,
        moveProjectEntry,
        renderFileProblems: (file) => (
          <WorkbenchProblemsPane
            projectPath={file.project}
            active
            activeFileRel={file.rel}
            filter={{ ...problemsFilter, activeFileOnly: true }}
            collapseNonce={problemsCollapseNonce}
            onOpenFile={openFileTab}
            onQuickFix={openProblemQuickFix}
          />
        ),
        handleFileDirty,
        registerEditorSaveHandle,
        paneProjectPathFor,
        sessionWorkspaceCwdFor: (sessionId) =>
          sessions.find((session) => session?.id === sessionId)?.workspace?.cwd || null,
        renderRightView: (id, active, titleDragProps, pane) =>
          renderWorkbenchSideView('right', id, active, titleDragProps, pane),
      },
      presentedLeaf
    );

  const renderPaneProblems = (leaf: PaneLeaf) =>
    renderPaneProblemsView(leaf, {
      bottomPanel,
      problemsFilter,
      setProblemsFilter,
      problemsCollapseNonce,
      setProblemsCollapseNonce,
      openFileTab,
      openProblemQuickFix,
    });

  // What the left views render from. The closed drawer refreshes its shown
  // view in the background whenever one of these changes (AppSidebarDrawer).
  const leftViewInputs = useMemo(
    () => [
      sessions,
      sessionCatalogReady,
      projects,
      workingSessionIds,
      unreadSessionIds,
      sidebarSelection,
      revealedProject,
    ],
    [sessions, sessionCatalogReady, projects, workingSessionIds, unreadSessionIds, sidebarSelection, revealedProject]
  );

  return {
    renderWorkbenchSideView,
    leftViewInputs,
    paneProjectPathFor,
    renderPaneSideDock,
    renderPaneProblems,
    dockSessionIds,
    sideFileEditorKept: (fileKey: string) => sideFileEditorKept(paneSideDocks, fileKey),
  };
}
