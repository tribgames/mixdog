// Browser entry of the separate-conversation cases: the session-switch rig, whose page is either the main window or, after
// `rig.separate`, the window of one conversation with the app's own surface in it.
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { separateKey } from '../../shared/separate-window';
import { stashComposerDraft } from '../composer-draft';
import { OPEN_IMPORTED_SESSION_EVENT } from '../import-conversation-events';
import { Content } from '../separate/content';
import { setOutPart } from '../separate/out-parts';
import { restorePart } from '../separate/part-state';
import { loadSeparateSurface } from '../separate/surfaces';
import { keepReaderPlaces } from '../transcript-list-reader-place';
import { surfaceView } from './session-switch-harness';

const { rig, mixdogDesktop } = window;
const part = (sessionId) => ({ kind: 'conversation', sessionId });
const told = [];
/** Each part the window went on with, and what the one before it left. */
const became = [];
/** The first messages of new tasks. */
const started = [];
let closed = 0;
let root = null;
let collect = null;

/** The session's row as the core lists it, and what the list tells since. */
const row = (id, more) => ({
  id,
  title: `Task ${id}`,
  preview: '',
  updatedAt: 1,
  messageCount: 1,
  cwd: 'C:/fixture',
  classification: 'task',
  projectPath: null,
  ...more,
});
const listeners = {
  deleted: new Set(),
  listed: new Set(),
  panel: new Set(),
  held: new Set(),
  handover: new Set(),
  browser: new Set(),
  settings: new Set(),
  models: new Set(),
  terminalRun: new Set(),
  sections: new Set(),
};
const needs = [];
const asked = [];
const hears = (set) => (listener) => {
  set.add(listener);
  return () => set.delete(listener);
};
const snapshots = new Map();
const lanes = new Set();
const subscribeSessionState = mixdogDesktop.subscribeSessionState;
mixdogDesktop.subscribeSessionState = (listener) => {
  lanes.add(listener);
  const stop = subscribeSessionState(listener);
  return () => {
    lanes.delete(listener);
    stop();
  };
};
mixdogDesktop.subscribeSessionState(({ sessionId, snapshot }) => snapshots.set(sessionId, snapshot));
/** A session the core makes for this page, as its answer brings it. */
const made = (id) => {
  rig.sessions.push(id);
  rig.core.read(id);
  return { sessionId: id, snapshot: snapshots.get(id) };
};
const invoke = mixdogDesktop.invokeCapability;
/** What a new task reads beside what a session does. */
const answers = {
  listPresets: [{ id: 'workflow-lead', provider: 'openai-oauth', model: 'test-model' }],
  listWorkflows: [],
  getOrchestrationMode: null,
  getConfiguredOrchestrationMode: null,
  getBranchMenu: null,
  getProjectBranchMenu: null,
};
Object.assign(mixdogDesktop, {
  invokeCapability: async (request) =>
    request.capability in answers ? { value: answers[request.capability] } : invoke(request),
  listSessions: async () => rig.sessions.map((id) => row(id)),
  listProjects: async () => ({ projects: [] }),
  subscribeSessions: hears(listeners.listed),
  subscribeSessionDeleted: hears(listeners.deleted),
  readActivityRailPins: async () => ({ pins: null }),
  subscribeActivityRailPins: () => () => undefined,
  subscribeSettingsChanged: hears(listeners.settings),
  subscribeProviderModelsChanged: hears(listeners.models),
  onTerminalRunRequested: hears(listeners.terminalRun),
  sections: {
    core: async () => false,
    snapshot: async () => ({ status: 'ready', entries: [] }),
    subscribe: hears(listeners.sections),
  },
  inheritSession: async () => {
    rig.core.seed('heir', 4);
    return made('heir');
  },
  submitNewTask: async (content) => {
    started.push(content);
    rig.core.prompt('begun');
    return { accepted: true, ...made('begun') };
  },
  separate: {},
});
const self = (sessionId, handover) => ({
  key: separateKey(part(sessionId)),
  part: part(sessionId),
  shows: async () => part(sessionId),
  handover: async () => handover,
  become: (next, left) => became.push({ part: next, left }),
  live: () => undefined,
  onCollect: (listener) => {
    collect = listener;
    return () => undefined;
  },
  onHandover: hears(listeners.handover),
  onState: () => () => undefined,
  end: () => (closed += 1),
  putBack: () => undefined,
  toggleMaximize: () => undefined,
  tell: (message) => told.push(message),
  needs: (size) => needs.push(size?.width ?? null),
  onPanel: hears(listeners.panel),
  onHeld: hears(listeners.held),
});

Object.assign(rig, {
  /** The sessions the core lists. */
  sessions: [],
  /** What the conversation gives away, as the bridge hands it over: from its own window, once this page is that. */
  leave: async (id) =>
    JSON.stringify(collect ? await collect() : await (await loadSeparateSurface('conversation')).collect(part(id))),
  back: (id, handover) => restorePart(part(id), JSON.parse(handover)),
  /** Whether conversation `id` stands in a window of its own, as the main window knows it. */
  out: (id, stands) => setOutPart(separateKey(part(id)), stands ? { part: part(id) } : null),
  /** This page becomes the window of conversation `id`, which stands there as this is done. */
  async separate(id, handover) {
    rig.sessions.push(id);
    const own = self(id, JSON.parse(handover));
    mixdogDesktop.separate = { self: own };
    document.querySelector('.app-shell').remove();
    // A window of its own never had the main window's panes, whose tabs say what places are kept.
    keepReaderPlaces(new Map([['separate-conversation', new Set([id])]]));
    const shell = document.createElement('div');
    shell.className = 'app-shell sidebar-collapsed';
    document.body.append(shell);
    root = createRoot(shell);
    root.render(<Content self={own} />);
    while (!document.querySelector('.pane-cell .conversation-persistent-surface'))
      await new Promise((resolve) => requestAnimationFrame(resolve));
  },
  endSeparate: () => flushSync(() => root.unmount()),
  separateView() {
    const cell = document.querySelector('.pane-cell');
    return surfaceView('separate', cell.querySelector('.conversation-persistent-surface'), cell);
  },
  told: () => told,
  became: () => became,
  started: () => started,
  /** What a fork from this window's conversation does once the core made it (message-undo.tsx). */
  forked(id, prompt) {
    rig.core.seed(id, 4);
    rig.sessions.push(id);
    stashComposerDraft(id, prompt);
    window.dispatchEvent(new CustomEvent(OPEN_IMPORTED_SESSION_EVENT, { detail: { sessionId: id } }));
  },
  /** `more` on the lane of `id`, as the core publishes it. */
  lane(id, more) {
    const update = { sessionId: id, snapshot: { ...snapshots.get(id), ...more }, frameSource: 'live' };
    for (const listener of [...lanes]) listener(update);
  },
  /** Another window wrote a setting, or changed the providers. */
  settingsChanged() {
    for (const listener of listeners.settings) listener({ scope: 'agent' });
    for (const listener of listeners.models) listener({ origin: 'another' });
  },
  /** The sub-agents the core lists. */
  pool(agents) {
    const entry = { section: 'agentPool', key: null, revision: 1, value: agents };
    const change = { section: 'agentPool', key: null, entry };
    for (const listener of listeners.sections) listener({ kind: 'sections', changes: [change] });
  },
  /** An agent ran a command in a terminal. */
  terminalRan(request) {
    for (const listener of listeners.terminalRun) listener(request);
  },
  /** The window is asked for more while it stands. */
  given(handover) {
    for (const listener of listeners.handover) listener(handover);
  },
  needs: () => needs,
  /** A panel let go over this window comes to it. */
  panel(panelPart, handover) {
    for (const listener of listeners.panel) listener(panelPart, handover, { window: 'conversation' });
  },
  /** This PC has the browser, with one page for the session id; ig.browserAsked is what its pane asks of it. */
  browser(id) {
    localStorage.setItem('mixdog.desktop.browser-feature-installed.v1', 'true');
    const page = { id: 't', title: 'Page', url: 'https://example.test/page', loading: false };
    const facts = {
      ...{ sessionId: id, seq: 1, frameId: 'f1', documentId: 'd1', webContentsId: 7 },
      ...{ url: page.url, title: page.title, loading: false, canGoBack: false, canGoForward: false },
      ...{ width: 100, height: 50, viewportWidth: 100, viewportHeight: 50 },
      tabs: [{ ...page, active: true, kind: 'page' }],
    };
    Object.assign(mixdogDesktop, {
      onBrowserOpenRequested: hears(listeners.browser),
      browserPageFrame: async () => {
        await new Promise((resolve) => setTimeout(resolve, 30));
        return facts;
      },
      browserPageMetadata: async () => facts,
      browserPageControl: async (sessionId, action) => void asked.push({ sessionId, ...action }),
      browserSetActiveGuest: async () => undefined,
      browserPanelShown: async () => undefined,
      browserPresentNative: async () => ({ enabled: false, shown: false }),
    });
  },
  browserAsked: () => asked,
  /** The host's request for the browser panel: an agent's page, a hand-over (guest-surface-requests.ts). */
  askBrowser(request) {
    for (const listener of [...listeners.browser]) listener(request);
  },
  closed: () => closed,
  deleted(id) {
    for (const listener of listeners.deleted) listener(id);
  },
  listed(id, more) {
    for (const listener of listeners.listed) listener([row(id, more)]);
  },
});
