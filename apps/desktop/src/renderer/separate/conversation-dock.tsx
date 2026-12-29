// The side dock of a conversation in a window of its own: the app's own dock over the window's one pane. Loaded when a
// panel first opens.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import type { DesktopBrowserOpenRequest } from '../../shared/contract';
import type { SeparateHandover, SeparatePanelKind } from '../../shared/separate-window';
import { DESKTOP_WORKSPACE_MIN_WIDTH } from '../../shared/window-layout';
import { agentPoolStore } from '../agent-activity-model';
import { bindAppFrameSideFileGuard } from '../app-root/app-frame-side-file-guard';
import { isSessionSideView, renderSessionSideView } from '../app-root/session-side-views';
import { useProjectEntryMove, useProjectEntryRename } from '../app-root/use-project-entry-rename';
import { useSessionSurfaceReveals } from '../app-root/use-session-surface-reveals';
import { useSideFileGuardOpeners } from '../app-root/use-side-file-guard';
import type { useSessionCatalog } from '../app-session-catalog';
import { renderPaneSideDockView, sideFileEditorKept } from '../app-shell-side-dock';
import { useSideViewSelection } from '../app-shell-side-views';
import type { BrowserPageRequest } from '../browser-page-request';
import type { ComposerOpenView } from '../composer-element-actions';
import { prefetchBrowserPane } from '../lazy-widgets';
import type { PaneLeaf } from '../pane-layout';
import { useSidePanelPlacement } from '../pane-side-dock-hooks';
import {
  paneDockActiveRoot,
  paneDockOpenNow,
  PANE_SIDE_DOCK_MIN_WIDTH,
  PANE_SIDE_DOCK_SHEET_FRAME_WIDTH,
} from '../pane-side-dock-model';
import { SessionBrowserParkingHost } from '../session-browser-surfaces';
import { SessionTerminalParkingHost } from '../session-terminal-surfaces';
import { SideFileEditorPortals } from '../side-file-editor-portals';
import { useAgentBrowserSurfaceRequests } from '../use-agent-browser-surface-requests';
import { useAppSideDocks } from '../use-app-side-docks';
import { useDirtyFiles } from '../use-dirty-files';
import { useSessionPaneSurfaces } from '../use-session-pane-surfaces';
import { useStableEvent } from '../use-stable-event';
import { useUnsavedQuestion } from '../use-unsaved-question';
import { UnsavedChangesDialog } from '../workbench-overlays-loader';
import type { WorkbenchSideViewDescriptor, WorkbenchSideViewId } from '../workbench-side-view-layout';
import { DEFAULT_PROBLEMS_PANEL_FILTER, WorkbenchProblemsPane } from '../WorkbenchProblems';
import { aimBeside, markPlace } from './aim';
import { arrivePanels, tellArrangement } from './arrived-panels';
import type { ConversationPanels } from './conversation-panels';
import { draftOf } from './draft-part';
import { usePanelWindow } from './out-parts';
import { separateSelf } from './self';

export { prefetchSideView } from '../app-shell-side-views';

/** What the window's strip shows of the dock. */
export interface DockShown {
  root: WorkbenchSideViewId | null;
  open: boolean;
}

/** What the conversation and its window ask of the dock. */
export interface DockControls {
  select(view: WorkbenchSideViewId): void;
  close(): void;
  toggle(): void;
  openView(view: ComposerOpenView, projectPath: string): void;
  openFile(project: string, rel: string, line?: number, accessToken?: string, column?: number): void;
  openFolder(project: string, rel: string): void;
  revealTerminal(sessionId: string): void;
  revealVisualize(sessionId: string): void;
  revealBrowser(request: BrowserPageRequest): void;
  /** The host's own request for the browser: an agent's page, a hand-over. */
  browserAsked(request: DesktopBrowserOpenRequest): void;
  /** The panel held over the window, null once none is. */
  mark(held: SeparatePanelKind | null): void;
}

export interface ConversationDockProps {
  leaf: PaneLeaf;
  /** The session, or the scope of a draft (draft-part.ts). */
  owner: string;
  handover: SeparateHandover;
  offered: ReadonlySet<WorkbenchSideViewId>;
  descriptors: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>;
  sessions: ReturnType<typeof useSessionCatalog>['sessions'];
  registeredProjectPath: (path: string) => string;
  /** A draft's project. */
  projectPath?: string;
  onControls(controls: DockControls): void;
  onShown(shown: DockShown): void;
}

const noop = (): void => undefined;
const nothingLoaded = async (): Promise<void> => undefined;
const NO_PROBLEM_FILTER = { ...DEFAULT_PROBLEMS_PANEL_FILTER, activeFileOnly: true };

/** What of the dock a conversation takes along; the other views are the window's. */
function carriedOpen(front: string | null): ConversationPanels['open'] {
  switch (front) {
    case 'terminal':
    case 'browser':
    case 'visualize':
    case 'session-diff':
    case 'file':
    case 'files':
    case 'diff':
      return front;
    default:
      return null;
  }
}

export default function ConversationDock({
  leaf,
  owner,
  handover,
  offered,
  descriptors,
  sessions,
  registeredProjectPath,
  projectPath: draftProjectPath,
  onControls,
  onShown,
}: ConversationDockProps) {
  const sessionId = draftOf(owner) ? '' : owner;
  const paneWorkspace = useMemo(
    () => ({ leaves: [leaf], focusedLeafId: leaf.id, focusLeaf: noop, promoteInLeaf: noop }),
    [leaf]
  );
  const surfaces = useSessionPaneSurfaces(sessionId ? [sessionId] : []);
  const docks = useAppSideDocks({ paneWorkspace, sessionSurfaces: surfaces, applySidebarOpen: noop, offered });
  const { paneSideDocks, workbenchSideLayout, sideViewPlaces, closePaneRightRegion } = docks;
  const { entry } = docks.displayedDockEntry(leaf.id, sessionId);
  // Attached, it stands in the side panel from the moment it is this window's.
  usePanelWindow('terminal', sessionId);

  const paneLeavesRef = useRef<PaneLeaf[]>([leaf]);
  const focusedLeafIdRef = useRef(leaf.id);
  const selectSideView = useSideViewSelection({
    sideOf: workbenchSideLayout.sideOf,
    groupFor: workbenchSideLayout.groupFor,
    showInSidePanel: sideViewPlaces.showInSidePanel,
    showAtHome: workbenchSideLayout.showAtHome,
    selectDock: paneSideDocks.select,
    activeSideViews: docks.activeSideViews,
    setActiveSideViews: docks.setActiveSideViews,
    sidebarOpen: false,
    applySidebarOpen: noop,
    closeSidebarPanels: noop,
    mountSidebarPanel: noop,
    trackSidebarPanelModule: noop,
    refreshProjects: nothingLoaded,
    paneLeavesRef,
    focusedLeafIdRef,
    paneLeaves: paneWorkspace.leaves,
    focusedLeafId: leaf.id,
    browserSurfaces: surfaces.browserSurfaces,
    pendingBrowserAutoReveal: surfaces.pendingBrowserAutoReveal,
    setSessionSideSurface: surfaces.setSessionSideSurface,
    setSessionPanelView: surfaces.setSessionPanelView,
  });

  const { dirtyFileKeys, editorSaveHandles, handleFileDirty, registerEditorSaveHandle } = useDirtyFiles();
  const unsaved = useUnsavedQuestion({ editorSaveHandles, handleFileDirty });
  const { sideFileGuardRef, openFileTab } = useSideFileGuardOpeners(noop);
  const sideFileGuard = bindAppFrameSideFileGuard({
    sideFileGuardRef,
    paneSideDocks,
    paneWorkspace,
    dirtyFileKeys,
    handleFileDirty,
    confirmSideFileExit: unsaved.confirmSideFileExit,
    openFileTabRaw: noop,
    singleTabLeaf: () => leaf.id,
  });
  const entrySync = { paneWorkspace, paneSideDocks, dirtyFileKeys, registerWorkspaceSelection: noop };
  const renameProjectEntry = useProjectEntryRename(entrySync);
  const moveProjectEntry = useProjectEntryMove(entrySync);

  const owners = useMemo(() => (sessionId ? [{ leafId: leaf.id, sessionId }] : []), [leaf.id, sessionId]);
  const ownerSources = () => ({ sessions, pool: agentPoolStore(window.mixdogDesktop).getSnapshot() ?? [] });
  const browserRequests = useAgentBrowserSurfaceRequests({
    owners,
    focusedLeafId: leaf.id,
    surfaces,
    ownerSources,
    prefetch: prefetchBrowserPane,
    select: paneSideDocks.select,
  });
  const { revealSessionTerminal, revealSessionVisualize } = useSessionSurfaceReveals({
    paneWorkspace,
    paneSideDocks,
    sessionPaneSurfaces: surfaces,
    sessionOwners: owners,
    ownerSources,
    showTerminalInSidePanel: sideViewPlaces.showTerminalInSidePanel,
  });

  const arrangement = useStableEvent(() => ({
    open: entry.open ? carriedOpen(entry.surface || entry.view) : null,
    dock: paneSideDocks.partOf(owner),
  }));
  // What came along stands before anything is asked of the dock.
  const arrange = useStableEvent(() => {
    const { open, dock } = arrivePanels(handover);
    if (dock) paneSideDocks.setPart(leaf.id, owner, dock);
    if (open === 'terminal' || open === 'browser' || open === 'visualize' || open === 'session-diff')
      selectSideView(open, leaf.id);
    else if (open === null) paneSideDocks.setOpen(leaf.id, false);
  });
  const controls = useRef({} as DockControls).current;
  Object.assign(controls, {
    select: (view) => selectSideView(view, leaf.id),
    close: () => closePaneRightRegion(leaf.id),
    toggle: docks.toggleDock,
    openView: (view, projectPath) => {
      if (view !== 'files') selectSideView(view, leaf.id);
      else if (!sideViewPlaces.showInSidePanel('files', leaf.id)) {
        const { folder } = paneSideDocks.entryFor(leaf.id);
        paneSideDocks.openFolder(leaf.id, projectPath, folder?.project === projectPath ? folder.rel : '');
      }
    },
    openFile: (project, rel, line, accessToken, column) =>
      sideFileGuard.openFileInSideDock(leaf.id, project, rel, line, accessToken, column),
    openFolder: (project, rel) => sideViewPlaces.openFolder(leaf.id, project, rel),
    revealTerminal: revealSessionTerminal,
    revealVisualize: revealSessionVisualize,
    revealBrowser: ({ sessionId: id, agent }) => browserRequests.current({ sessionId: id }, false, !agent),
    browserAsked: (request) => browserRequests.current(request, true, false),
    mark: (held) => {
      const box = document.querySelector(`.pane-cell[data-pane-id="${leaf.id}"]`)?.getBoundingClientRect();
      markPlace(held && box ? aimBeside(held, { x: box.right - 1, y: box.bottom - 1 }, { id: leaf.id, box }) : null);
    },
  } satisfies DockControls);
  useLayoutEffect(() => {
    arrange();
    onControls(controls);
    return tellArrangement(arrangement);
  }, [arrange, arrangement, controls, onControls]);

  const root = paneDockActiveRoot(entry);
  const open = paneDockOpenNow(entry);
  useLayoutEffect(() => onShown({ root, open }), [onShown, root, open]);
  // As in the main window, a dock at the side leaves the conversation its floor.
  const beside = useSidePanelPlacement() !== 'bottom' && open;
  useEffect(() => {
    const cell = document.querySelector(`.pane-cell[data-pane-id="${leaf.id}"]`);
    const width =
      window.innerWidth -
      (cell?.clientWidth ?? window.innerWidth) +
      DESKTOP_WORKSPACE_MIN_WIDTH +
      PANE_SIDE_DOCK_MIN_WIDTH +
      PANE_SIDE_DOCK_SHEET_FRAME_WIDTH;
    separateSelf()?.needs(beside ? { width, height: 1 } : null);
  }, [beside, leaf.id]);

  const row = sessions.find((session) => session?.id === sessionId);
  const projectPath = draftProjectPath ?? registeredProjectPath(String(row?.projectPath || ''));
  const [collapseNonce] = useState(0);
  const { pendingUnsavedClose } = unsaved;
  return (
    <>
      {renderPaneSideDockView(leaf, true, {
        paneWorkspace,
        paneSideDocks,
        sessionSurfaces: surfaces,
        workbenchSideLayout,
        sideViewPlaces,
        sideViewDescriptors: descriptors,
        dockBodyWarm: false,
        closePaneRightRegion,
        selectWorkbenchSideView: selectSideView,
        openFileTab,
        sideFileGuard,
        renameProjectEntry,
        moveProjectEntry,
        renderFileProblems: (file) => (
          <WorkbenchProblemsPane
            projectPath={file.project}
            active
            activeFileRel={file.rel}
            filter={NO_PROBLEM_FILTER}
            collapseNonce={collapseNonce}
            onOpenFile={openFileTab}
          />
        ),
        handleFileDirty,
        registerEditorSaveHandle,
        paneProjectPathFor: () => projectPath,
        sessionWorkspaceCwdFor: (id) => sessions.find((session) => session?.id === id)?.workspace?.cwd || null,
        renderRightView: (id, active, pane) =>
          isSessionSideView(id)
            ? renderSessionSideView(id, active, pane, {
                sessions,
                registeredProjectPath,
                paneSideDocks,
                sideFileGuard,
                focusPane: noop,
              })
            : null,
      })}
      {createPortal(
        <>
          <SessionBrowserParkingHost controller={surfaces.browserSurfaces} />
          <SessionTerminalParkingHost controller={surfaces.terminalSurfaces} />
          <SideFileEditorPortals kept={(fileKey) => sideFileEditorKept(paneSideDocks, fileKey)} />
          {pendingUnsavedClose && (
            <UnsavedChangesDialog
              title={pendingUnsavedClose.files.map((file) => file.title).join(', ')}
              busy={unsaved.unsavedCloseBusy}
              error={unsaved.unsavedCloseError}
              onSave={() => void unsaved.saveAndClosePendingTab()}
              onDiscard={unsaved.discardAndClosePendingTab}
              onCancel={unsaved.cancelPendingTabClose}
            />
          )}
        </>,
        document.querySelector('.desktop-body') ?? document.body
      )}
    </>
  );
}
