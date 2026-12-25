// A conversation alone in a window: its title, its messages and composer, and its session panel. It shows them as a pane of
// the main window does, and what it opens outside itself it asks the main window for (conversation-requests.ts).
import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { DesktopModelSelection } from '../../shared/contract';
import { isAgentHomeSessionId } from '../../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import type { SeparateMessage, SeparatePart } from '../../shared/separate-window';
import { isDeletedBotSession } from '../agent-chat-mode';
import { agentHomeTitle } from '../agent-contacts-model';
import { openAgentProfile } from '../agent-panel-tab';
import { createPaneConversationRenderer } from '../app-root/app-conversation-pane-renderer';
import { useAppInvocation } from '../app-root/use-app-invocation';
import { useUnreadViewedSession } from '../app-root/use-unread-viewed-session';
import { setOpenSessionViews, useSessionCatalog } from '../app-session-catalog';
import { useUnreadSessions } from '../app-unread-sessions';
import { useWorkspaceShortcuts } from '../app-workspace-shortcuts';
import { BrowserApprovalHost } from '../BrowserApprovalHost';
import { takeBrowserPartBack } from '../browser-windows';
import { loadCommandSurfaceModule } from '../command-surface-loader';
import { type ComposerElementActions, ComposerElementActionsProvider } from '../composer-element-actions';
import { forgetComposerScope } from '../composer-draft';
import { collectConversation, keepConversation, restoreConversation, spendHandover } from '../conversation-handover';
import { commandSurfaceSnapshotsEqual } from '../desktop-snapshot-store';
import { showDesktopToast } from '../desktop-toasts';
import { EMPTY_SNAPSHOT } from '../desktop-types';
import { emptyDraftPanePrefs } from '../draft-pane-prefs-store';
import { t } from '../i18n';
import { OPEN_IMPORTED_SESSION_EVENT, type OpenImportedSessionDetail } from '../import-conversation-events';
import type { NavigationSelection, WorkspaceTab } from '../nav-types';
import type { PaneLeaf } from '../pane-layout';
import { PaneDockToggles } from '../pane-dock-toggles';
import { PaneKeyContext } from '../pane-key-context';
import { useSessionPanelShown } from '../pane-side-dock-hooks';
import { DownloadSessionContext } from '../project-file-download';
import { DesktopLoadingSurface } from '../RendererRecovery';
import { sessionDisplayTitle } from '../session-display-title';
import { defaultSessionLaneStore, useSessionLane } from '../session-lane-store';
import { registerSessionRailRoom, sessionRailFit, useSessionRailWidth } from '../session-rail-layout';
import { SessionRailCard } from '../SessionRailCard';
import type { CommandSurface as CommandSurfaceName } from '../slash-commands';
import { SurfaceActiveContext } from '../surface-activity';
import { displayProject, navigationKey } from '../text-format';
import { useAppProjectCatalog } from '../use-app-project-catalog';
import { usePaneTypingFocus } from '../use-composer-focus';
import { useSidebarReferences } from '../sidebar-reference-cache';
import { useStableEvent } from '../use-stable-event';
import { useScreenSessions, useVisibleSessions } from '../use-visible-sessions';
import { takeVisualizePartBack } from '../visualize-windows';
import { WorkspaceTabStrip } from '../WorkspaceTabStrip';
import { collectArrivedPanels } from './arrived-panels';
import { askMainWindow, type ConversationRequests, forwardShellRequests } from './conversation-requests';
import { useEngagedSession } from './engaged-sessions';
import { separateSelf } from './self';
import type { SeparateSurface, SeparateSurfaceProps } from './surface';
import { useConversationDock, useDockAtOnce } from './use-conversation-dock';

type ConversationPart = Extract<SeparatePart, { kind: 'conversation' }>;

const CommandSurface = lazy(() => loadCommandSurfaceModule().then((module) => ({ default: module.CommandSurface })));

/** The key this window's only pane goes by. */
const PANE = 'separate-conversation';
const TITLE_REFERENCES = ['agents'] as const;
const NO_REFERENCES: Parameters<typeof useSidebarReferences>[1] = [];
const noop = (): void => undefined;

function tellMainWindow(message: SeparateMessage): void {
  window.mixdogDesktop?.separate?.self?.tell(message);
}

/** The conversation's row, its read marks, and the end of the window with its session. */
function useOwnSession(sessionId: string, onClose: () => void) {
  const viewed = useRef(sessionId);
  const unreadViewed = useRef(sessionId);
  const screen = useRef<readonly string[]>([sessionId]);
  const unread = useUnreadSessions({ viewedSessionRef: unreadViewed, screenSessionIdsRef: screen, separate: true });
  const { sessions, refreshSessions, subscribeRemoved } = useSessionCatalog(
    unread.reconcileUnreadSessions,
    unread.promoteUnreadSessions,
    unread.forgetUnreadSession,
    false
  );
  useUnreadViewedSession({
    navigationSelection: useMemo(() => ({ kind: 'session', id: sessionId }), [sessionId]),
    requestedSessionId: '',
    sidebarOpen: false,
    dockOpen: false,
    bottomPanelOpen: false,
    settingsOpen: false,
    sessions,
    viewedSessionRef: viewed,
    unreadViewedSessionRef: unreadViewed,
    screenSessionIdsRef: screen,
    consumeUnread: unread.consumeUnread,
  });
  useEffect(() => {
    void refreshSessions().catch(noop);
  }, [refreshSessions]);
  const close = useStableEvent(onClose);
  useEffect(
    () =>
      subscribeRemoved((ids) => {
        if (!ids.includes(sessionId)) return;
        forgetComposerScope(sessionId);
        close();
      }),
    [close, sessionId, subscribeRemoved]
  );
  const row = sessions.find((session) => session.id === sessionId);
  // An archived conversation opened as one stays; one archived while it stands here is put away.
  const archived = useRef<boolean | null>(null);
  useEffect(() => {
    if (!row) return;
    const before = archived.current;
    archived.current = row.archived === true;
    if (before === false && archived.current) close();
  }, [close, row]);
  return { sessions, row };
}

/** The session panel beside the conversation, as wide as the window leaves it (session-rail-layout.ts); a dock that is
 *  there draws it itself. */
function useSessionPanel(cell: { current: HTMLElement | null }, docked: boolean) {
  const shown = useSessionPanelShown();
  const preferred = useSessionRailWidth();
  const [cellWidth, setCellWidth] = useState(0);
  useLayoutEffect(() => {
    const element = cell.current;
    if (!element) return undefined;
    const measure = () => setCellWidth(element.clientWidth);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [cell]);
  const fit = sessionRailFit({ cellWidth, railPref: preferred });
  const room = useRef(fit);
  room.current = fit;
  useEffect(
    () => (docked ? undefined : registerSessionRailRoom(PANE, () => (room.current.width > 0 ? 'free' : 'none'))),
    [docked]
  );
  return { shown, fit };
}

function useCommandSurface(sessionId: string) {
  const [surface, setSurface] = useState<CommandSurfaceName | null>(null);
  const lane = useSessionLane(surface ? sessionId : '', defaultSessionLaneStore, commandSurfaceSnapshotsEqual);
  const close = useCallback(() => setSurface(null), []);
  const openSettings = useCallback((section: ConversationRequests['open-settings']['section'] = null) => {
    setSurface(null);
    askSettings(section);
  }, []);
  const element = surface && (
    <Suspense fallback={<DesktopLoadingSurface label={t('Loading view…')} overlay onCancel={close} />}>
      <CommandSurface
        key={surface}
        surface={surface}
        open
        sessionId={surface === 'stats' ? '' : sessionId}
        snapshot={lane ?? EMPTY_SNAPSHOT}
        onInherit={surface === 'inherit' ? inheritInMainWindow : undefined}
        onOpenSettings={surface === 'doctor' ? openSettings : undefined}
        onClose={close}
      />
    </Suspense>
  );
  return { element, open: setSurface };
}

function askSettings(section: ConversationRequests['open-settings']['section'] = null): void {
  askMainWindow(tellMainWindow, 'open-settings', { section });
}

/** The app's own keymap over a window with one tab: what it opens outside the conversation opens in the main window. */
function useOwnShortcuts(sessionId: string, tab: WorkspaceTab, toggleDock: () => void, onClose: () => void): void {
  const palette = (mode: ConversationRequests['open-palette']['mode']) => () =>
    askMainWindow(tellMainWindow, 'open-palette', { mode });
  useWorkspaceShortcuts({
    tabs: [tab],
    activeTabKey: tab.key,
    navigateTab: noop,
    startTask: () => askMainWindow(tellMainWindow, 'new-task', { sessionId, inherit: false }),
    startProjectlessTask: () =>
      askMainWindow(tellMainWindow, 'new-task', { sessionId, inherit: false, projectless: true }),
    openSettings: askSettings,
    toggleSidebar: noop,
    toggleDock,
    togglePanel: noop,
    openQuickAccess: palette('files'),
    openCommandPalette: palette('commands'),
    openFindInFiles: palette('find'),
    openTabSwitcher: noop,
    focusSiblingPane: noop,
    focusVerticalPane: noop,
    navigateBack: noop,
    navigateForward: noop,
  });
  const close = useStableEvent(onClose);
  useEffect(() => {
    window.addEventListener('mixdog:close-active-tab', close);
    return () => window.removeEventListener('mixdog:close-active-tab', close);
  }, [close]);
}

/** A fork was put into the session list by the core; its draft is in this window (message-undo.tsx). */
function openForksInMainWindow(): () => void {
  const open = async (event: Event) => {
    const { sessionId } = (event as CustomEvent<OpenImportedSessionDetail>).detail;
    askMainWindow(tellMainWindow, 'open-fork', { sessionId, handover: await collectConversation(sessionId) });
  };
  window.addEventListener(OPEN_IMPORTED_SESSION_EVENT, open);
  return () => window.removeEventListener(OPEN_IMPORTED_SESSION_EVENT, open);
}

async function inheritInMainWindow(
  sessionId: string,
  route: DesktopModelSelection,
  options?: { compact: boolean }
): Promise<void> {
  askMainWindow(tellMainWindow, 'inherit-session', { sessionId, route, ...options });
}

function Surface(props: SeparateSurfaceProps<ConversationPart>) {
  useDockAtOnce(props.handover);
  return <ConversationSurface {...props} />;
}

function ConversationSurface({
  part: { sessionId },
  handover: given,
  onClose,
}: SeparateSurfaceProps<ConversationPart>) {
  // Before anything below reads what it brings. One given later brings a panel alone.
  const [handover] = useState(() => {
    restoreConversation(sessionId, given);
    return given;
  });
  useLayoutEffect(() => {
    defaultSessionLaneStore.start();
    setOpenSessionViews([sessionId]);
  }, [sessionId]);
  useEffect(() => forwardShellRequests(tellMainWindow), []);
  useEffect(openForksInMainWindow, []);
  useVisibleSessions([sessionId]);
  useScreenSessions([sessionId]);
  useEngagedSession(sessionId);
  usePaneTypingFocus(PANE, 'session');
  const cell = useRef<HTMLDivElement>(null);
  const { sessions, row } = useOwnSession(sessionId, onClose);
  const { projects, registeredProjectPath } = useAppProjectCatalog(EMPTY_SNAPSHOT);
  const [error, setError] = useState('');
  useEffect(() => {
    if (error) showDesktopToast(error, 'error');
  }, [error]);
  const { invokeResult, errors } = useAppInvocation({ error, connected: true, setError });
  const [leaf] = useState<PaneLeaf>(() => {
    const selection = { kind: 'session', id: sessionId } as const;
    return { type: 'leaf', id: PANE, tabs: [selection], activeKey: navigationKey(selection) };
  });
  const { ask, dock, ...panels } = useConversationDock({
    leaf,
    sessionId,
    handover: given,
    sessions,
    registeredProjectPath,
  });
  const panel = useSessionPanel(cell, dock !== null);
  const commandSurface = useCommandSurface(sessionId);

  const { values: references } = useSidebarReferences(
    window.mixdogDesktop,
    isAgentHomeSessionId(sessionId) ? TITLE_REFERENCES : NO_REFERENCES,
    isAgentHomeSessionId(sessionId)
  );
  const title =
    (isDeletedBotSession(sessionId) ? null : agentHomeTitle(sessionId, references.agents)) ??
    sessionDisplayTitle(row, t('Untitled session'));
  const selection: NavigationSelection = { kind: 'session', id: sessionId };
  const tab: WorkspaceTab = { key: navigationKey(selection), title, selection };
  useOwnShortcuts(sessionId, tab, () => ask((beside) => beside.toggle()), onClose);

  const submit = useCallback<ReturnType<Parameters<typeof createPaneConversationRenderer>[0]['paneSubmitFor']>>(
    async (content, options) => {
      spendHandover(String(handover.id ?? ''));
      return window.mixdogDesktop.submitToSession(sessionId, content, options);
    },
    [sessionId, handover.id]
  );
  const elementActions = useMemo<ComposerElementActions>(
    () => ({
      openView: (view, _leafId, projectPath) => {
        if (view === 'files') ask((beside) => beside.openView(view, projectPath));
        else panels.select(view);
      },
      openSessions: () => askMainWindow(tellMainWindow, 'open-sessions', {}),
      openUsage: () => commandSurface.open('stats'),
      views: panels.views,
      descriptors: panels.descriptors,
    }),
    [ask, commandSurface.open, panels.descriptors, panels.select, panels.views]
  );
  const renderConversation = createPaneConversationRenderer({
    conversationHandoff: null,
    resolvedDraftPrefsFor: emptyDraftPanePrefs,
    sessions,
    registeredProjectPath,
    projectChromeLabel: (path) => displayProject(path).name,
    selectedSession: undefined,
    headerTitleEditingSessionId: '',
    headerTitleDraft: '',
    headerTitleInvalid: false,
    openHeaderTitleEditor: noop,
    setHeaderTitleDraft: noop,
    commitHeaderTitleEditor: noop,
    closeHeaderTitleEditor: noop,
    requestedSessionId: '',
    invokeResult,
    errors,
    paneSubmitFor: () => submit,
    paneDraftSubmitFor: () => submit,
    submit,
    applySnapshot: noop,
    composerFocusRequest: 0,
    conversationNewTask: () => askMainWindow(tellMainWindow, 'new-task', { sessionId, inherit: false }),
    conversationClearToNewTask: () => askMainWindow(tellMainWindow, 'new-task', { sessionId, inherit: true }),
    conversationClearProject: noop,
    conversationResumeSession: (id) => askMainWindow(tellMainWindow, 'open-session', { sessionId: id }),
    openSidebar: () => askMainWindow(tellMainWindow, 'open-sessions', {}),
    conversationOpenProjects: () => askMainWindow(tellMainWindow, 'open-projects', {}),
    openSettings: askSettings,
    projects,
    stageNewTaskModelSelection: noop,
    rememberSessionRouteForNextTask: noop,
    stageNewTaskWorkflow: noop,
    stageNewTaskOrchestrationMode: noop,
    conversationSelectProject: noop,
    openConversationCommandSurface: commandSurface.open,
    openFileTab: noop,
    openFileInSideDock: (_leafId, project, rel, line, accessToken, column) =>
      ask((beside) => beside.openFile(project, rel, line, accessToken, column)),
    openFolderInSideDock: (_leafId, project, rel) => ask((beside) => beside.openFolder(project, rel)),
    openSessionDiffInSideDock: () => panels.select('session-diff'),
    openAgentSession: (id) => askMainWindow(tellMainWindow, 'open-session', { sessionId: id }),
    replaceWithInheritedSession: inheritInMainWindow,
    moveSessionToProject: async (id, projectPath) => window.mixdogDesktop.setSessionProject?.(id, projectPath),
    addProject: () => askMainWindow(tellMainWindow, 'add-project', {}),
  });

  return (
    <SurfaceActiveContext.Provider value={true}>
      <div ref={cell} className="pane-cell is-focused" data-pane-id={PANE}>
        <DownloadSessionContext.Provider value={sessionId}>
          <WorkspaceTabStrip
            tabs={[tab]}
            activeKey={tab.key}
            sessions={sessions}
            focused
            paneId={PANE}
            single
            trailing={
              <PaneDockToggles
                {...panels.strip}
                descriptors={panels.descriptors}
                sessionBound
                sessionPanel
                sessionId={sessionId}
                leafId={PANE}
                onSelect={panels.select}
                onClose={() => ask((beside) => beside.close())}
              />
            }
            onSelectTab={() => {
              if (isAgentHomeSessionId(sessionId)) openAgentProfile(sessionId);
            }}
            onCloseTab={noop}
            onReorderTab={noop}
            onNewTask={noop}
            onRenameSession={(id, name) => window.mixdogDesktop.renameSession(id, name)}
            onFavoriteSession={async (id, favorite) => window.mixdogDesktop.setSessionFavorite?.(id, favorite)}
          />
          <div className="pane-surface-stack">
            <div className="pane-conversation-slot">
              <div className="conversation-persistent-surface">
                <ComposerElementActionsProvider value={elementActions}>
                  <PaneKeyContext.Provider value={PANE}>
                    {renderConversation(selection, true, noop, PANE)}
                  </PaneKeyContext.Provider>
                </ComposerElementActionsProvider>
              </div>
            </div>
          </div>
          <div className="pane-footer-slot" />
          {dock}
          {!dock && panel.shown && (
            <SessionRailCard
              leafId={PANE}
              sessionId={sessionId}
              width={panel.fit.width}
              reserve={panel.fit.reserve}
              covered={panel.fit.width === 0}
            />
          )}
        </DownloadSessionContext.Provider>
      </div>
      {commandSurface.element}
      <BrowserApprovalHost />
    </SurfaceActiveContext.Provider>
  );
}

export const separateSurface: SeparateSurface<ConversationPart> = {
  kind: 'conversation',
  Surface,
  collect: async ({ sessionId }) => {
    // The main window's panels are collected beside its conversation (part-state.ts).
    const [handover, panels] = await Promise.all([
      collectConversation(sessionId),
      separateSelf() ? collectArrivedPanels() : null,
    ]);
    return panels ? { ...handover, panels } : handover;
  },
  restore: (part, handover) => {
    takeVisualizePartBack(part);
    takeBrowserPartBack(part);
    restoreConversation(part.sessionId, handover);
  },
  keep: ({ sessionId }, handover) => keepConversation(sessionId, handover),
};
