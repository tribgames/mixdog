import type React from 'react';
import { Suspense, useMemo, useRef } from 'react';
import { isAgentChatSession } from './agent-chat-mode';
import type { useSessionCatalog } from './app-session-catalog';
import { SideMarkdownPreview } from './lazy-widgets';
import type { PaneLeaf } from './pane-layout';
import { paneActiveSelection } from './pane-layout';
import { navigationKey } from './text-format';
import {
  paneDockActiveRoot,
  paneDockFileCloseEndsDock,
  paneDockOpenNow,
  paneDockOwnerOf,
  paneFilesShowing,
  PaneSideDock,
  type PaneSideDockFile,
  type PaneSideDockFolder,
} from './pane-side-dock';
import { PaneDockToggles } from './pane-dock-toggles';
import { StudioStripTools } from './studio-strip-tools';
import { agentChatStripGroups, codingStripGroups, paneRightGroupsFor } from './routines-tile';
import type { PaneDockFilesSurface as PaneDockFilesSurfaceComponent } from './pane-dock-files';
import { useDeferredModule } from './deferred-module';
import { paneDockFilesModule } from './first-screen-deferred';
import { DeferredPersistentSurface } from './PaneSurfaceGate';
import { EDITOR_STARTUP_DELAY_MS, ReadyEditorPane } from './app-shell-components';
import { DesktopLoadingSurface } from './RendererRecovery';
import { t } from './i18n';
import { sideFileDirtyKey, type createSideFileGuard } from './side-file-guard';
import { sideFileKey } from './side-file-tabs';
import type { EditorSaveHandle } from './use-pane-tab-close';
import {
  isSessionSidePanelView,
  sessionPanelViewIn,
  sessionSideDockEntryForSession,
  sessionSurfaceSessionFor,
} from './session-side-surface-policy';
import { SessionBrowserSlot } from './session-browser-surfaces';
import { SessionTerminalSlot } from './session-terminal-surfaces';
import { prewarmSessionTerminal } from './SessionTerminalTabs';
import { sessionTerminalCwd } from './session-terminal-tabs';
import type { SidePanelPart } from './SessionRailCard';
import { SidePanelViewPlace } from './side-panel-views';
import { isConversationView } from './side-view-groups';
import { SideViewScope } from './side-view-title';
import type { TerminalPathRequest } from './terminal-links';
import { resolveAbsoluteLocalPath } from './local-link-resolver';
import { showErrorToast } from './desktop-toasts';
import { prefetchSessionChanges } from './session-changes-store';
import { sessionDiffStripHasTabs } from './use-session-diff-tabs';
import { panelShut, panelWindow } from './separate/out-parts';
import { focusPaneComposer } from './use-composer-focus';
import type { useSessionPaneSurfaces } from './use-session-pane-surfaces';
import type { useAppSideDocks } from './use-app-side-docks';
import type { usePaneWorkspace } from './pane-workspace-state';
import type { WorkbenchSideViewDescriptor, WorkbenchSideViewId } from './workbench-side-view-layout';

/** An absolute `path:line:column` Ctrl+clicked in a session terminal: the file
 *  opens in this pane's side editor at that spot. */
function openTerminalFile(
  guard: ReturnType<typeof createSideFileGuard>,
  leafId: string,
  sessionId: string,
  { path, line, column }: TerminalPathRequest
): void {
  resolveAbsoluteLocalPath(path, sessionId)
    .then((target) => {
      if (!target.directory)
        guard.openFileInSideDock(leafId, target.project, target.path, line, target.accessToken, column);
    })
    .catch((error: unknown) => showErrorToast(t('Unable to open file'), error));
}

/** The Files tree (Explorer) is no first screen's surface: its chunk loads on
 *  first mount or from the idle lane, behind the delayed loading surface. */
function PaneDockFilesSurface(props: React.ComponentProps<typeof PaneDockFilesSurfaceComponent>) {
  const module = useDeferredModule(paneDockFilesModule, { bootSurface: props.active ? 'dock-files' : undefined });
  return module ? <module.PaneDockFilesSurface {...props} /> : <DesktopLoadingSurface label={t('Loading view…')} />;
}

interface PaneDockContext {
  paneWorkspace: Pick<ReturnType<typeof usePaneWorkspace>, 'focusLeaf'>;
  paneSideDocks: ReturnType<typeof useAppSideDocks>['paneSideDocks'];
  sessionSurfaces: ReturnType<typeof useSessionPaneSurfaces>;
  workbenchSideLayout: ReturnType<typeof useAppSideDocks>['workbenchSideLayout'];
  sideViewPlaces: Pick<ReturnType<typeof useAppSideDocks>['sideViewPlaces'], 'revealedFolder'>;
  sideViewDescriptors: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>;
  dockBodyWarm: boolean;
  closePaneRightRegion: (leafId: string, agentMayReopen?: boolean) => void;
  selectWorkbenchSideView: (id: WorkbenchSideViewId, paneLeafId?: string) => void;
  openFileTab: (project: string, rel: string, line?: number, accessToken?: string) => void;
  sideFileGuard: ReturnType<typeof createSideFileGuard>;
  renameProjectEntry?: (projectPath: string, relPath: string, newName: string) => Promise<void>;
  moveProjectEntry?: (projectPath: string, relPath: string, targetDirRel: string) => Promise<void>;
  renderFileProblems: (file: PaneSideDockFile) => React.ReactNode;
  handleFileDirty: (key: string, dirty: boolean) => void;
  registerEditorSaveHandle: (key: string, save: EditorSaveHandle | null, released?: EditorSaveHandle) => void;
  paneProjectPathFor: (leaf: PaneLeaf) => string;
  sessions: ReturnType<typeof useSessionCatalog>['sessions'];
  /** The session list was read: a session it does not hold has no row to wait for. */
  sessionsReady: boolean;
  renderRightView: (
    id: WorkbenchSideViewId,
    active: boolean,
    pane: { leafId: string; projectPath: string; sessionId: string; prewarm: boolean }
  ) => React.ReactNode;
}

/** `groups`: the tab's own right-side groups (paneRightGroupsFor); a session
 *  view they do not hold is not shown. */
function sessionDockEntry(
  leaf: PaneLeaf,
  sessionId: string,
  paneSideDocks: PaneDockContext['paneSideDocks'],
  sessionSurfaces: PaneDockContext['sessionSurfaces'],
  groups: readonly (readonly string[])[]
) {
  return sessionSideDockEntryForSession(
    paneSideDocks.entryFor(leaf.id),
    sessionId,
    sessionSurfaces.sessionSideSurfaces.get(sessionId) ?? null,
    sessionSurfaces.sessionDiffs.get(sessionId) ?? null,
    sessionPanelViewIn(groups, sessionSurfaces.sessionPanelViews.get(sessionId)),
    sessionSurfaces.panelViewFronts.has(sessionId),
    paneDockOwnerOf(paneActiveSelection(leaf))
  );
}

/** What the pane's session panel is drawn for when no session is: a New Task draft, or a Studio tab by its
 *  navigation key (the Studio draws its own settings into the panel). */
function paneRailDraftId(active: ReturnType<typeof paneActiveSelection>): string | undefined {
  if (active?.kind === 'new') return active.draftId || 'default';
  if (active?.kind === 'studio') return navigationKey(active);
  return undefined;
}

export function renderPaneSideDockView(
  leaf: PaneLeaf,
  focused: boolean,
  context: PaneDockContext,
  presentedLeaf?: PaneLeaf
): React.ReactNode {
  const handingOver = Boolean(presentedLeaf && presentedLeaf !== leaf);
  const dockLeaf = handingOver && presentedLeaf ? presentedLeaf : leaf;
  const active = paneActiveSelection(dockLeaf);
  const sessionId = active?.kind === 'session' ? active.id : '';
  const groups = paneRightGroupsFor(context.workbenchSideLayout.layout.right, sessionId);
  const entry = sessionDockEntry(dockLeaf, sessionId, context.paneSideDocks, context.sessionSurfaces, groups);
  // What this tab's own session opened, never the pane entry another tab of the pane may have written.
  const changesView =
    sessionPanelViewIn(groups, context.sessionSurfaces.sessionPanelViews.get(sessionId)) === 'session-diff';
  const prewarm = focused && context.dockBodyWarm;
  // A child session's terminal revealed in this conversation's dock (its
  // owner chain): the slot shows the child's terminal. A child's browser
  // page shows in this session's own browser as a borrowed tab.
  const surfaceSession = (surface: 'terminal') =>
    sessionSurfaceSessionFor(context.sessionSurfaces.sessionSurfaceSources, sessionId, surface);
  const projectPath = context.paneProjectPathFor(dockLeaf);
  // The Files tree reopens on the folder it last revealed in this
  // Project, else on the Project root.
  const filesRel = entry.folder?.project === projectPath ? entry.folder.rel : '';
  const incomingActive = handingOver ? paneActiveSelection(leaf) : null;
  const incomingSessionId = incomingActive?.kind === 'session' ? incomingActive.id : '';
  const incomingDraftId = paneRailDraftId(incomingActive) ?? '';
  const incomingGroups = incomingActive
    ? paneRightGroupsFor(context.workbenchSideLayout.layout.right, incomingSessionId)
    : [];
  const incomingDockOpen =
    Boolean(incomingActive) &&
    incomingGroups.length > 0 &&
    paneDockOpenNow(
      sessionDockEntry(leaf, incomingSessionId, context.paneSideDocks, context.sessionSurfaces, incomingGroups)
    );
  const incomingRail =
    incomingSessionId || incomingDraftId
      ? { sessionId: incomingSessionId, draftId: incomingDraftId, dockOpen: incomingDockOpen }
      : undefined;

  const renderTerminal = (surfaceActive: boolean, exiting: boolean, attached = false) => {
    if (!sessionId) return null;
    const terminalSession = surfaceSession('terminal');
    const folderOf = (id: string) => sessionTerminalCwd(context.sessions.find((session) => session?.id === id));
    const cwd = folderOf(terminalSession) || folderOf(sessionId);
    // A shell keeps the folder it starts in: none starts before the session's is known.
    const shown = surfaceActive && (cwd !== '' || context.sessionsReady);
    return (
      <SessionTerminalSlot
        controller={context.sessionSurfaces.terminalSurfaces}
        sessionId={terminalSession}
        cwd={cwd || null}
        active={shown}
        foreground={shown && focused && !exiting}
        exiting={exiting}
        attachedLeafId={attached ? leaf.id : undefined}
        onOpenPath={(request) => openTerminalFile(context.sideFileGuard, leaf.id, terminalSession, request)}
      />
    );
  };
  const renderFiles = (folder: PaneSideDockFolder, surfaceActive: boolean, onClose?: () => void) => (
    <PaneDockFilesSurface
      folder={folder}
      active={surfaceActive}
      // The side-dock rules: a tree file opens in this pane's side editor
      // behind the unsaved-edit guard.
      onOpenFile={(project, rel, mode) =>
        context.sideFileGuard.openFileInSideDock(
          leaf.id,
          project,
          rel,
          undefined,
          undefined,
          undefined,
          undefined,
          mode === 'pinned'
        )
      }
      onRenameEntry={context.renameProjectEntry}
      onMoveEntry={context.moveProjectEntry}
      onClose={onClose}
    />
  );
  // Attached, the terminal and the tree show in the panel; the dock has them only while it shows them itself, for a
  // pane whose panel could not.
  const panelViews = context.workbenchSideLayout.layout.panel ?? [];
  const owner = paneDockOwnerOf(active);
  const terminalInPanel =
    panelViews.includes('terminal') &&
    !(paneDockOpenNow(entry) && paneDockActiveRoot(entry) === 'terminal') &&
    panelWindow('terminal', surfaceSession('terminal')) === null &&
    !panelShut('terminal', surfaceSession('terminal'));
  const filesInPanel = panelViews.includes('files') && !paneFilesShowing(entry);
  const panelPart = (id: WorkbenchSideViewId): SidePanelPart | null => {
    if (!isConversationView(id))
      return focused ? { id, render: (shown) => <SidePanelViewPlace id={id} active={shown} /> } : null;
    if (id === 'terminal' ? !terminalInPanel || !sessionId : !filesInPanel || !owner) return null;
    const folder = context.sideViewPlaces.revealedFolder(leaf.id, owner) ?? { project: projectPath, rel: '', nonce: 0 };
    if (id === 'files' && !folder.project) return null;
    return {
      id,
      render: (shown) => (
        <SideViewScope id={id} leafId={leaf.id} active={shown}>
          {id === 'terminal' ? renderTerminal(shown, false, true) : renderFiles(folder, shown)}
        </SideViewScope>
      ),
    };
  };
  const panelParts = panelViews.flatMap((id) => panelPart(id) ?? []);

  return (
    <SessionToggleDescriptors
      base={context.sideViewDescriptors}
      leafId={leaf.id}
      sessionId={sessionId}
      renderParked={context.sessionSurfaces.terminalSurfaces.prewarm}
    >
      {(descriptors) => (
        <PaneSideDock
          panelParts={panelParts}
          leafId={leaf.id}
          entry={entry}
          sessionId={sessionId}
          draftId={paneRailDraftId(active)}
          handingOver={handingOver}
          incomingRail={incomingRail}
          terminalSessionId={surfaceSession('terminal')}
          sessionBound={Boolean(sessionId)}
          onOpenFiles={projectPath ? () => context.paneSideDocks.openFolder(leaf.id, projectPath, filesRel) : undefined}
          groups={groups}
          // Agent mode: no Changes in the phone ⋯ switch; the changes card opens it.
          switchGroups={
            isAgentChatSession(sessionId) ? groups.filter((group) => !group.includes('session-diff')) : undefined
          }
          descriptors={descriptors}
          focused={focused}
          prewarm={prewarm}
          onFocusPane={() => context.paneWorkspace.focusLeaf(leaf.id)}
          onSelect={(id) => context.selectWorkbenchSideView(id, leaf.id)}
          onClose={() => context.closePaneRightRegion(leaf.id)}
          onReturn={() => {
            context.closePaneRightRegion(leaf.id, true);
            focusPaneComposer(leaf.id);
          }}
          onCloseDiff={() => {
            // A session's own diff closes in its session map; the pane entry
            // never held it.
            if (entry.diff?.source === 'session' && sessionId) {
              context.sessionSurfaces.setSessionDiff(sessionId, null);
              return;
            }
            context.paneSideDocks.closeDiff(leaf.id);
          }}
          onCloseFile={() => context.sideFileGuard.closeSideFile(leaf.id, () => context.closePaneRightRegion(leaf.id))}
          onCloseFileTab={(fileKey) =>
            context.sideFileGuard.closeSideFileTab(
              leaf.id,
              fileKey,
              paneDockFileCloseEndsDock(entry, fileKey, changesView && sessionDiffStripHasTabs(sessionId))
                ? () => context.closePaneRightRegion(leaf.id)
                : undefined
            )
          }
          onCloseFileTabs={(fileKeys, show) => context.sideFileGuard.closeSideFileTabs(leaf.id, fileKeys, show)}
          onActivateFile={(fileKey) => context.paneSideDocks.activateFile(leaf.id, fileKey)}
          onKeepFile={(fileKey) => context.paneSideDocks.keepFile(leaf.id, fileKey)}
          onCloseFolder={() => {
            context.paneSideDocks.closeFolder(leaf.id);
            context.closePaneRightRegion(leaf.id);
          }}
          openFileTab={context.openFileTab}
          renderFilesSurface={
            filesInPanel ? undefined : (folder, surfaceActive, side) => renderFiles(folder, surfaceActive, side.onClose)
          }
          renderFileProblems={context.renderFileProblems}
          renderFileSurface={(file, surfaceActive, side) =>
            renderSideFileSurface(leaf.id, focused, context, file, surfaceActive, side)
          }
          renderBrowserSurface={(surfaceActive, exiting, covering) => {
            if (!sessionId) return null;
            return (
              <SessionBrowserSlot
                controller={context.sessionSurfaces.browserSurfaces}
                sessionId={sessionId}
                active={surfaceActive}
                foreground={surfaceActive && focused && !exiting}
                exiting={exiting}
                covering={covering}
              />
            );
          }}
          renderTerminalSurface={terminalInPanel ? undefined : renderTerminal}
          renderView={(id, viewActive) =>
            context.renderRightView(id, isSessionSidePanelView(id) ? viewActive && entry.surface === '' : viewActive, {
              leafId: leaf.id,
              projectPath,
              sessionId,
              prewarm,
            })
          }
        />
      )}
    </SessionToggleDescriptors>
  );
}

/** A side file keeps its one editor while any dock holds its tab, whether or
 *  not a pane draws its slot (side-file-editor-portals). */
export function sideFileEditorKept(paneSideDocks: PaneDockContext['paneSideDocks'], fileKey: string): boolean {
  return Object.values(paneSideDocks.docks).some((entry) =>
    [entry, ...Object.values(entry.held ?? {})].some((part) =>
      part.files?.some((file) => sideFileKey(file) === fileKey)
    )
  );
}

/** One file of a pane's side dock: the editor (or Markdown preview) in its persistent surface. */
function renderSideFileSurface(
  leafId: string,
  focused: boolean,
  context: PaneDockContext,
  file: PaneSideDockFile,
  surfaceActive: boolean,
  side: Parameters<NonNullable<React.ComponentProps<typeof PaneSideDock>['renderFileSurface']>>[2]
): React.ReactNode {
  const reveal = file.line ? { line: file.line, column: file.column, nonce: file.nonce } : null;
  const onOpenAt = file.accessToken
    ? undefined
    : (rel: string, line?: number) => context.openFileTab(file.project, rel, line);
  return (
    <DeferredPersistentSurface
      // A replacement file remounts, so its model, dirty state and save
      // handle never carry over from the previous one.
      key={sideFileKey(file)}
      active
      startupDelayMs={EDITOR_STARTUP_DELAY_MS}
      fallback={<DesktopLoadingSurface label={t('Loading editor…')} />}
    >
      {file.sidePreview ? (
        <Suspense fallback={<DesktopLoadingSurface label={t('Loading editor…')} />}>
          <SideMarkdownPreview
            projectPath={file.project}
            relPath={file.rel}
            accessToken={file.accessToken}
            active={surfaceActive}
            onSideChrome={side.onChrome}
            onOpenFile={(project, rel, line) =>
              context.sideFileGuard.openFileInSideDock(
                leafId,
                project,
                rel,
                line,
                undefined,
                undefined,
                sideFileKey(file)
              )
            }
          />
        </Suspense>
      ) : (
        <ReadyEditorPane
          // The file's one side editor keeps its surface when its tab changes pane.
          surfaceKey={`side-file:${sideFileKey(file)}`}
          projectPath={file.project}
          relPath={file.rel}
          accessToken={file.accessToken}
          active={surfaceActive}
          focused={surfaceActive && focused}
          onSideChrome={side.onChrome}
          onShowProblems={side.onShowProblems}
          onDirty={(dirty) => {
            context.handleFileDirty(sideFileDirtyKey(file), dirty);
            // An edit makes a preview tab a normal one.
            if (dirty) context.paneSideDocks.keepFile(leafId, sideFileKey(file));
          }}
          onSaveHandle={(save, released) => context.registerEditorSaveHandle(sideFileDirtyKey(file), save, released)}
          reveal={reveal}
          onOpenAt={onOpenAt}
          // A link followed inside this tab opens in the dock, remembering
          // its origin tab (a fresh preview tab is kept, not replaced).
          onOpenFile={(project, rel, line, accessToken) =>
            context.sideFileGuard.openFileInSideDock(
              leafId,
              project,
              rel,
              line,
              accessToken,
              undefined,
              sideFileKey(file)
            )
          }
        />
      )}
    </DeferredPersistentSurface>
  );
}

function sessionToggleDescriptors(
  base: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>,
  leafId: string,
  sessionId: string,
  renderParked: (sessionId: string) => void
): ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor> {
  const terminal = base.get('terminal');
  const changes = base.get('session-diff');
  if (!sessionId || (!terminal && !changes)) return base;
  const descriptors = new Map(base);
  if (terminal) {
    descriptors.set('terminal', {
      ...terminal,
      onPrefetch: () => {
        terminal.onPrefetch?.();
        prewarmSessionTerminal(sessionId, renderParked);
      },
    });
  }
  if (changes) {
    descriptors.set('session-diff', {
      ...changes,
      onPrefetch: () => {
        changes.onPrefetch?.();
        prefetchSessionChanges(sessionId, { paneKey: leafId });
      },
    });
  }
  return descriptors;
}

/** Hands its children the pane's session descriptors. They live in this pane
 *  dock's own render: one stable map per base map, pane and session while it
 *  is mounted, dropped with it (a session change builds the next). */
function SessionToggleDescriptors({
  base,
  leafId,
  sessionId,
  renderParked,
  children,
}: {
  base: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>;
  leafId: string;
  sessionId: string;
  renderParked: (sessionId: string) => void;
  children: (descriptors: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>) => React.ReactNode;
}) {
  // The caller's callback may be rebuilt every render; the map keeps calling the latest.
  const latest = useRef(renderParked);
  latest.current = renderParked;
  const descriptors = useMemo(
    () => sessionToggleDescriptors(base, leafId, sessionId, (id) => latest.current(id)),
    [base, leafId, sessionId]
  );
  return <>{children(descriptors)}</>;
}
export function renderPaneDockStripTrailing(
  leaf: PaneLeaf,
  {
    workbenchSideLayout,
    paneSideDocks,
    sessionSurfaces,
    sideViewDescriptors,
    selectWorkbenchSideView,
    closePaneRightRegion,
    focusLeaf,
    focusedLeafId,
  }: {
    workbenchSideLayout: ReturnType<typeof useAppSideDocks>['workbenchSideLayout'];
    paneSideDocks: ReturnType<typeof useAppSideDocks>['paneSideDocks'];
    sessionSurfaces: ReturnType<typeof useSessionPaneSurfaces>;
    sideViewDescriptors: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>;
    selectWorkbenchSideView: (id: WorkbenchSideViewId, paneLeafId?: string) => void;
    closePaneRightRegion: (leafId: string) => void;
    focusLeaf: (leafId: string) => void;
    focusedLeafId: string;
  }
): React.ReactNode {
  const active = leaf.tabs.find((tab) => navigationKey(tab) === leaf.activeKey);
  const panelViews = workbenchSideLayout.layout.panel ?? [];
  if (!active) return null;
  const sessionId = active.kind === 'session' ? active.id : '';
  const paneGroups = paneRightGroupsFor(workbenchSideLayout.layout.right, sessionId);
  // The dock as PaneSideDock shows it for this tab.
  const entry = sessionDockEntry(leaf, sessionId, paneSideDocks, sessionSurfaces, paneGroups);
  const dockOpen = paneGroups.length > 0 && paneDockOpenNow(entry);
  if (active.kind !== 'session' && active.kind !== 'new') {
    // A tab with no conversation has the panel only for what is attached to it, Studio also for its settings.
    const panelHere = leaf.id === focusedLeafId && !panelViews.every(isConversationView);
    if (active.kind !== 'studio' && !panelHere) return null;
    return (
      <>
        {active.kind === 'studio' && <StudioStripTools leafId={leaf.id} />}
        <PaneDockToggles
          groups={[]}
          descriptors={sideViewDescriptors}
          activeRoot={null}
          sessionBound={false}
          sessionPanel
          dockOpen={dockOpen}
          leafId={leaf.id}
          onSelect={() => {}}
          onClose={() => closePaneRightRegion(leaf.id)}
        />
      </>
    );
  }
  const agentChat = isAgentChatSession(sessionId);
  const groups = agentChat ? agentChatStripGroups(paneGroups) : codingStripGroups(paneGroups);
  return (
    <SessionToggleDescriptors
      base={sideViewDescriptors}
      leafId={leaf.id}
      sessionId={sessionId}
      renderParked={sessionSurfaces.terminalSurfaces.prewarm}
    >
      {(descriptors) => (
        <PaneDockToggles
          groups={groups}
          descriptors={descriptors}
          activeRoot={paneDockActiveRoot(entry)}
          sessionBound={Boolean(sessionId)}
          sessionId={sessionId}
          leafId={leaf.id}
          sessionPanel
          panelViews={panelViews}
          dockOpen={dockOpen}
          onSelect={(id) => {
            focusLeaf(leaf.id);
            selectWorkbenchSideView(id, leaf.id);
          }}
          onClose={() => {
            focusLeaf(leaf.id);
            closePaneRightRegion(leaf.id);
          }}
        />
      )}
    </SessionToggleDescriptors>
  );
}
