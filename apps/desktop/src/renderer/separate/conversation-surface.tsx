// A conversation alone in a window: its title, its messages and composer, and its session panel. It shows them as a pane of
// the main window does, and what it opens outside itself it asks the main window for (conversation-requests.ts). What takes
// its place there, a new task or a session made from it, takes it here.
import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { DesktopModelSelection, SessionSnapshot } from '../../shared/contract';
import { isAgentHomeSessionId } from '../../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import { sessionProjectPath } from '../../shared/project-identity';
import type { SeparateHandover, SeparateMessage, SeparatePart } from '../../shared/separate-window';
import { isDeletedBotSession } from '../agent-chat-mode';
import { agentHomeTitle } from '../agent-contacts-model';
import { openAgentProfile } from '../agent-panel-tab';
import { createPaneConversationRenderer } from '../app-root/app-conversation-pane-renderer';
import { useAppInvocation } from '../app-root/use-app-invocation';
import { useUnreadViewedSession } from '../app-root/use-unread-viewed-session';
import { setOpenSessionViews, useSessionCatalog } from '../app-session-catalog';
import { inheritSessionInPlace } from '../app-session-inheritance';
import { useUnreadSessions } from '../app-unread-sessions';
import { subscribeShownLanes, useAppUiOpenRequest } from '../app-shell-ui-open-request';
import { useWorkspaceShortcuts } from '../app-workspace-shortcuts';
import { BrowserApprovalHost } from '../BrowserApprovalHost';
import { takeBrowserPartBack } from '../browser-windows';
import { loadCommandSurfaceModule } from '../command-surface-loader';
import { type ComposerElementActions, ComposerElementActionsProvider } from '../composer-element-actions';
import { forgetComposerScope, sessionOfPromotedDraft } from '../composer-draft';
import {
  collectConversation,
  restoreConversation,
  spendHandover,
  storeClosedConversation,
} from '../conversation-handover';
import { commandSurfaceSnapshotsEqual } from '../desktop-snapshot-store';
import { showDesktopToast } from '../desktop-toasts';
import { EMPTY_SNAPSHOT } from '../desktop-types';
import { emptyDraftPanePrefs } from '../draft-pane-prefs-store';
import { t } from '../i18n';
import { OPEN_IMPORTED_SESSION_EVENT, type OpenImportedSessionDetail } from '../import-conversation-events';
import { useMixyStatus } from '../mixy-identity';
import type { NavigationSelection, WorkspaceTab } from '../nav-types';
import type { PaneLeaf } from '../pane-layout';
import { PaneDockToggles } from '../pane-dock-toggles';
import { PaneKeyContext } from '../pane-key-context';
import { useSessionPanelShown } from '../pane-side-dock-hooks';
import { DownloadSessionContext } from '../project-file-download';
import { DesktopLoadingSurface } from '../RendererRecovery';
import { sessionDisplayTitle } from '../session-display-title';
import { takeRequestedBuiltInFeature } from '../settings/built-in-feature-request';
import { defaultSessionLaneStore, seedCreatedSessionLane, useSessionLane } from '../session-lane-store';
import { requestSessionRead } from '../session-read-request';
import { registerSessionRailRoom, sessionRailFit, useSessionRailWidth } from '../session-rail-layout';
import { SessionRailCard } from '../SessionRailCard';
import { useSetupChangeAnnouncer } from '../setup-change-refresh';
import type { CommandSurface as CommandSurfaceName } from '../slash-commands';
import { SurfaceActiveContext } from '../surface-activity';
import { displayProject, navigationKey } from '../text-format';
import { useAppProjectCatalog } from '../use-app-project-catalog';
import { usePaneTypingFocus } from '../use-composer-focus';
import { useSidebarReferences } from '../sidebar-reference-cache';
import { useStableEvent } from '../use-stable-event';
import { useScreenSessions, useVisibleSessions } from '../use-visible-sessions';
import { takeVisualizePartBack } from '../visualize-windows';
import { adoptWorktreeChoice, draftWorktreeChoice } from '../worktree-branch-model';
import { WorkspaceTabStrip } from '../WorkspaceTabStrip';
import { collectArrivedPanels } from './arrived-panels';
import { askMainWindow, type ConversationRequests, forwardShellRequests } from './conversation-requests';
import { useCoverHeld } from './cover';
import { conversationTab, draftOf } from './draft-part';
import { useEngagedSession } from './engaged-sessions';
import { surfaceAsked } from './out-parts';
import { separateSelf } from './self';
import type { SeparateSurface, SeparateSurfaceProps } from './surface';
import { useConversationDock, useDockAtOnce } from './use-conversation-dock';
import { useWindowDraft } from './use-window-draft';

type ConversationPart = Extract<SeparatePart, { kind: 'conversation' }>;

const CommandSurface = lazy(() => loadCommandSurfaceModule().then((module) => ({ default: module.CommandSurface })));

/** The key this window's only pane goes by. */
const PANE = 'separate-conversation';
const conversation = (sessionId: string): ConversationPart => ({ kind: 'conversation', sessionId });
const TITLE_REFERENCES = ['agents'] as const;
const NO_REFERENCES: Parameters<typeof useSidebarReferences>[1] = [];
const noop = (): void => undefined;

function tellMainWindow(message: SeparateMessage): void {
  window.mixdogDesktop?.separate?.self?.tell(message);
}

/** The conversation's row, its read marks, and the end of the window with its session. */
function useOwnSession(sessionId: string, selection: NavigationSelection, onClose: () => void) {
  const viewed = useRef(sessionId);
  const unreadViewed = useRef(sessionId);
  const screen = useRef<readonly string[]>([]);
  const unread = useUnreadSessions({ viewedSessionRef: unreadViewed, screenSessionIdsRef: screen, separate: true });
  const { sessions, refreshSessions, stageCreatedSession, subscribeRemoved } = useSessionCatalog(
    unread.reconcileUnreadSessions,
    unread.promoteUnreadSessions,
    unread.forgetUnreadSession,
    false
  );
  useUnreadViewedSession({
    navigationSelection: selection,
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
  const [ready, setReady] = useState(false);
  useEffect(() => {
    void refreshSessions()
      .catch(noop)
      .then(() => setReady(true));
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
  const archived = useRef<{ id: string; is: boolean } | null>(null);
  useEffect(() => {
    if (!row) return;
    const before = archived.current;
    archived.current = { id: row.id, is: row.archived === true };
    if (before?.id === row.id && !before.is && archived.current.is) close();
  }, [close, row]);
  return { sessions, ready, row, refreshSessions, stageCreatedSession };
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

type Inherit = (sessionId: string, route: DesktopModelSelection, options?: { compact: boolean }) => Promise<void>;

function useCommandSurface(sessionId: string, inherit: Inherit) {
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
        onInherit={
          surface === 'inherit'
            ? async (...asked) => {
                await inherit(...asked);
                close();
              }
            : undefined
        }
        onOpenSettings={surface === 'doctor' ? openSettings : undefined}
        onOpenUpdate={askUpdate}
        onClose={close}
      />
    </Suspense>
  );
  return { element, open: setSurface };
}

const askUpdate = (): void => askMainWindow(tellMainWindow, 'open-update', {});

function askSettings(section: ConversationRequests['open-settings']['section'] = null): void {
  // The built-in whose dialog was asked for here opens in the main window, where Extensions is.
  const builtIn = takeRequestedBuiltInFeature();
  askMainWindow(tellMainWindow, 'open-settings', { section, ...(builtIn ? { builtIn } : {}) });
}

/** The app's own keymap over a window with one tab: what it opens outside the conversation opens in the main window. */
function useOwnShortcuts(tab: WorkspaceTab, toggleDock: () => void, onClose: () => void): void {
  const palette = (mode: ConversationRequests['open-palette']['mode']) => () =>
    askMainWindow(tellMainWindow, 'open-palette', { mode });
  useWorkspaceShortcuts({
    tabs: [tab],
    activeTabKey: tab.key,
    navigateTab: noop,
    startTask: () => askMainWindow(tellMainWindow, 'new-task', {}),
    startProjectlessTask: () => askMainWindow(tellMainWindow, 'new-task', { projectless: true }),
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

/** What waits for the conversation, put where it is read as it is shown. */
function restoreOwn({ sessionId }: ConversationPart, handover: SeparateHandover): void {
  restoreConversation(sessionId, handover);
  const choice = handover.worktree as ReturnType<typeof draftWorktreeChoice> | undefined;
  if (choice) adoptWorktreeChoice(draftOf(sessionId), choice);
}

/** What the window brought for the conversation it has, restored before anything reads it. What it is given later is a
 *  panel's. */
function useBrought(part: ConversationPart, given: SeparateHandover): SeparateHandover {
  const brought = useRef<{ owner: string; handover: SeparateHandover } | null>(null);
  if (brought.current?.owner !== part.sessionId) {
    restoreOwn(part, given);
    brought.current = { owner: part.sessionId, handover: given };
  }
  return brought.current.handover;
}

/** The pane's conversation is mounted anew for another one, and stays for the session its own draft became. */
function useConversationKey(owner: string): string {
  const shown = useRef({ owner, key: owner });
  if (shown.current.owner !== owner) {
    const { owner: before, key } = shown.current;
    shown.current = { owner, key: sessionOfPromotedDraft(before) === owner ? key : owner };
  }
  return shown.current.key;
}

/** The window goes on with a session made from its conversation: an inherited one, or a fork. */
function useSuccessors({
  leaf,
  title,
  refreshSessions,
  onGoOn,
  setError,
}: {
  leaf: PaneLeaf;
  title: string;
  refreshSessions: ReturnType<typeof useSessionCatalog>['refreshSessions'];
  onGoOn: SeparateSurfaceProps<ConversationPart>['onGoOn'];
  setError(error: string): void;
}): Inherit {
  const now = useRef(leaf);
  now.current = leaf;
  const inherit = useStableEvent(async (...[source, route, options]: Parameters<Inherit>): Promise<void> => {
    let gone: Promise<void> | undefined;
    await inheritSessionInPlace(
      source,
      route,
      {
        inherit: (...asked) => window.mixdogDesktop.inheritSession(...asked),
        leaves: () => [now.current],
        focusedLeafId: () => PANE,
        sourceTitle: () => title,
        refreshSessions,
        readSession: requestSessionRead,
        snapshot: (id) => defaultSessionLaneStore.get(id) as SessionSnapshot,
        prepare: seedCreatedSessionLane,
        replace: (_leafId, next) => {
          gone = onGoOn({ part: conversation(next.id) });
        },
      },
      options
    );
    await gone;
  });
  const openFork = useStableEvent(async (event: Event) => {
    const { sessionId } = (event as CustomEvent<OpenImportedSessionDetail>).detail;
    try {
      await Promise.all([refreshSessions().catch(noop), requestSessionRead(sessionId)]);
      await onGoOn({ part: conversation(sessionId) });
    } catch (error) {
      setError(error instanceof Error ? error.message : String(error));
    }
  });
  useEffect(() => {
    window.addEventListener(OPEN_IMPORTED_SESSION_EVENT, openFork);
    return () => window.removeEventListener(OPEN_IMPORTED_SESSION_EVENT, openFork);
  }, [openFork]);
  return inherit;
}

function Surface(props: SeparateSurfaceProps<ConversationPart>) {
  useDockAtOnce(props.part.sessionId, props.handover);
  return <ConversationSurface {...props} />;
}

function ConversationSurface({ part, handover: given, onClose, onGoOn }: SeparateSurfaceProps<ConversationPart>) {
  const { sessionId: owner } = part;
  const draftId = draftOf(owner);
  const sessionId = draftId ? '' : owner;
  const handover = useBrought(part, given);
  const conversationKey = useConversationKey(owner);
  const selection = useMemo(() => conversationTab(owner), [owner]);
  const leaf = useMemo<PaneLeaf>(
    () => ({ type: 'leaf', id: PANE, tabs: [selection], activeKey: navigationKey(selection) }),
    [selection]
  );
  const shown = useMemo(() => (sessionId ? [sessionId] : []), [sessionId]);
  useLayoutEffect(() => {
    defaultSessionLaneStore.start();
    setOpenSessionViews(shown);
  }, [shown]);
  useEffect(() => forwardShellRequests(tellMainWindow), []);
  useVisibleSessions(shown);
  useScreenSessions(shown);
  useEngagedSession(owner);
  usePaneTypingFocus(PANE, selection.kind);
  const cell = useRef<HTMLDivElement>(null);
  const { sessions, ready, row, refreshSessions, stageCreatedSession } = useOwnSession(sessionId, selection, onClose);
  const catalog = useAppProjectCatalog(EMPTY_SNAPSHOT);
  const { projects, registeredProjectPath } = catalog;
  const [error, setError] = useState('');
  useEffect(() => {
    if (error) showDesktopToast(error, 'error');
  }, [error]);
  const { invokeResult, errors } = useAppInvocation({ error, connected: true, setError });
  // Another conversation is typed into at once, as in a pane.
  const [focusRequest, setFocusRequest] = useState(0);
  const goOn = useStableEvent(async (...[next, how]: Parameters<typeof onGoOn>): Promise<void> => {
    await onGoOn(next, how);
    if (how !== 'became') setFocusRequest((asked) => asked + 1);
  });
  const draft = useWindowDraft({ selection, leaf, catalog, stageCreatedSession, tell: tellMainWindow, onGoOn: goOn });
  const { ask, dock, ...panels } = useConversationDock({
    leaf,
    owner,
    handover: given,
    sessions,
    sessionsReady: ready,
    registeredProjectPath,
    projectPath: draft.prefs?.projectPath ?? sessionProjectPath(row, projects),
  });
  const panel = useSessionPanel(cell, dock !== null);

  const { values: references } = useSidebarReferences(
    window.mixdogDesktop,
    isAgentHomeSessionId(sessionId) ? TITLE_REFERENCES : NO_REFERENCES,
    isAgentHomeSessionId(sessionId)
  );
  useMixyStatus(window.mixdogDesktop, isAgentHomeSessionId(sessionId));
  const sessionTitle =
    (isDeletedBotSession(sessionId) ? null : agentHomeTitle(sessionId, references.agents)) ??
    sessionDisplayTitle(row, t('Untitled session'));
  const title = draftId ? t('New task') : sessionTitle;
  useCoverHeld(sessionId !== '' && !row);
  useLayoutEffect(() => {
    document.title = title;
  }, [title]);
  const tab: WorkspaceTab = { key: navigationKey(selection), title, selection };
  useOwnShortcuts(tab, () => ask((beside) => beside.toggle()), onClose);
  const inherit = useSuccessors({ leaf, title, refreshSessions, onGoOn: goOn, setError });
  const commandSurface = useCommandSurface(sessionId, inherit);
  useSetupChangeAnnouncer(null, sessionId, subscribeShownLanes);
  useAppUiOpenRequest({ openConversationCommandSurface: commandSurface.open, openSettings: askSettings });
  const askedSurface = surfaceAsked(given);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each asking comes with a handover of its own
  useEffect(() => {
    if (askedSurface) commandSurface.open(askedSurface);
  }, [given, askedSurface, commandSurface.open]);

  const submit = useCallback<ReturnType<Parameters<typeof createPaneConversationRenderer>[0]['paneSubmitFor']>>(
    async (content, options) => {
      spendHandover(String(handover.id ?? ''));
      return sessionId
        ? window.mixdogDesktop.submitToSession(sessionId, content, options)
        : draft.submit(content, options);
    },
    [sessionId, handover.id, draft.submit]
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
    resolvedDraftPrefsFor: () => draft.prefs ?? emptyDraftPanePrefs(),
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
    composerFocusRequest: focusRequest,
    conversationNewTask: () => askMainWindow(tellMainWindow, 'new-task', {}),
    conversationClearToNewTask: (id) => void draft.clear(id),
    conversationClearProject: () => draft.stage({ projectPath: '' }),
    conversationResumeSession: (id) => askMainWindow(tellMainWindow, 'open-session', { sessionId: id }),
    openSidebar: () => askMainWindow(tellMainWindow, 'open-sessions', {}),
    conversationOpenProjects: () => askMainWindow(tellMainWindow, 'open-projects', {}),
    openSettings: askSettings,
    projects,
    stageNewTaskModelSelection: draft.stageModel,
    rememberSessionRouteForNextTask: draft.sessionModelApplied,
    stageNewTaskWorkflow: (workflow) => draft.stage({ workflow }),
    stageNewTaskOrchestrationMode: (orchestrationMode) => draft.stage({ orchestrationMode }),
    conversationSelectProject: (path) => draft.stage({ projectPath: path.trim() }),
    openConversationCommandSurface: commandSurface.open,
    openFileTab: noop,
    openFileInSideDock: (_leafId, project, rel, line, accessToken, column) =>
      ask((beside) => beside.openFile(project, rel, line, accessToken, column)),
    openFolderInSideDock: (_leafId, project, rel) => ask((beside) => beside.openFolder(project, rel)),
    openSessionDiffInSideDock: () => panels.select('session-diff'),
    openAgentSession: (id) => askMainWindow(tellMainWindow, 'open-session', { sessionId: id }),
    replaceWithInheritedSession: inherit,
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
                sessionBound={!draftId}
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
              <div key={conversationKey} className="conversation-persistent-surface">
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
              draftId={draftId}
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
    const draftId = draftOf(sessionId);
    const worktree = draftId ? draftWorktreeChoice(draftId) : null;
    // The main window's panels are collected beside its conversation (part-state.ts).
    const [handover, panels] = await Promise.all([
      collectConversation(sessionId),
      separateSelf() ? collectArrivedPanels() : null,
    ]);
    return { ...handover, ...(worktree ? { worktree } : {}), ...(panels ? { panels } : {}) };
  },
  restore: (part, handover) => {
    takeVisualizePartBack(part);
    takeBrowserPartBack(part);
    restoreOwn(part, handover);
  },
  store: ({ sessionId }, handover) => storeClosedConversation(sessionId, handover),
};
