// What a pane's side dock shows of its session beside the terminal, the browser and files: its changes, Visualize, and the
// panel of a bot or a room.
import type React from 'react';
import type { useSessionCatalog } from '../app-session-catalog';
import type { AgentRoomPanel as AgentRoomPanelComponent } from '../AgentRoomPanel';
import { useDeferredModule } from '../deferred-module';
import { showErrorToast } from '../desktop-toasts';
import type { Snapshot } from '../desktop-types';
import {
  agentRoomPanelModule,
  routinesPaneModule,
  sessionDiffPaneModule,
  visualizePaneModule,
} from '../first-screen-deferred';
import { t } from '../i18n';
import { resolveLocalLink } from '../local-link-resolver';
import { requestPaneDockClose } from '../pane-dock-chrome';
import { DesktopLoadingSurface } from '../RendererRecovery';
import type { RoutinesPane as RoutinesPaneComponent } from '../RoutinesPane';
import type { SessionDiffPane as SessionDiffPaneComponent } from '../SessionDiffPane';
import { ArrivedPanel } from '../separate/ArrivedPanel';
import { panelWindow } from '../separate/out-parts';
import { SessionDiffLoadingShell } from '../session-diff-chrome';
import { useSessionDiffTurnLifetime } from '../session-diff-focus';
import { isAbsolutePath } from '../session-diff-model';
import { useSessionLaneSelector } from '../session-lane-store';
import { SessionPanelSlot } from '../side-file-editor-portals';
import type { createSideFileGuard } from '../side-file-guard';
import { sideFileKey } from '../side-file-tabs';
import type { useAppSideDocks } from '../use-app-side-docks';
import type { VisualizePane as VisualizePaneComponent } from '../VisualizePane';
import type { WorkbenchSideViewId } from '../workbench-side-view-layout';
import { sessionChangesCwd, sessionOwnsWorkspace } from './workspace-targets';

interface SessionSideViewContext {
  sessions: ReturnType<typeof useSessionCatalog>['sessions'];
  registeredProjectPath: (path: string) => string;
  paneSideDocks: ReturnType<typeof useAppSideDocks>['paneSideDocks'];
  sideFileGuard: ReturnType<typeof createSideFileGuard>;
  focusPane(leafId: string): void;
}

type SessionSideView = 'session-diff' | 'routines' | 'room' | 'visualize';
export const isSessionSideView = (id: WorkbenchSideViewId): id is SessionSideView =>
  id === 'session-diff' || id === 'routines' || id === 'room' || id === 'visualize';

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

// A Changes-pane file opens as a (pinned) tab of the pane's own side dock.
// Project files are already relative; a file outside the project resolves
// through the same absolute-path route chat file links use (one-off grant).
function openSessionDiffFile(
  sideFileGuard: SessionSideViewContext['sideFileGuard'],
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

export function renderSessionSideView(
  id: SessionSideView,
  active: boolean,
  pane: { leafId: string; projectPath: string; sessionId: string },
  { sessions, registeredProjectPath, paneSideDocks, sideFileGuard, focusPane }: SessionSideViewContext
): React.ReactNode {
  if (id === 'session-diff') {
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
    // The dock draws this panel view's header (title + fold X).
    return <RoutinesPane sessionId={pane.sessionId} active={active} leafId={pane.leafId} />;
  }
  if (id === 'room') {
    return <AgentRoomPanel sessionId={pane.sessionId} active={active} leafId={pane.leafId} />;
  }
  if (id === 'visualize') {
    if (panelWindow('visualize', pane.sessionId)) return null;
    return (
      <ArrivedPanel key={pane.sessionId} kind="visualize" sessionId={pane.sessionId}>
        <SessionPanelSlot
          panelKey={`visualize:${pane.sessionId}`}
          leafId={pane.leafId}
          active={active}
          kept={() => panelWindow('visualize', pane.sessionId) === null}
          onFocusPane={() => focusPane(pane.leafId)}
        >
          <VisualizePane sessionId={pane.sessionId} active={active} onClose={() => requestPaneDockClose('visualize')} />
        </SessionPanelSlot>
      </ArrivedPanel>
    );
  }
}
