import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { registerHooks } from 'node:module';
import test from 'node:test';

// The hand-over over this host's own parts: real page records, sessions, lifecycle, passkey fence, throttling and idle
// reclaim. Only Electron's windows and debugger are stand-ins.
let nextId = 1;

class FakeGuest extends EventEmitter {
  constructor() {
    super();
    Object.assign(this, { id: nextId++, url: '', loads: [], reloads: 0, destroyed: false, throttled: null, sent: [] });
    this.navigationHistory = { length: () => 1 };
    let attached = false;
    this.debugger = Object.assign(new EventEmitter(), {
      isAttached: () => attached,
      attach: () => (attached = true),
      detach: () => (attached = false),
      sendCommand: async (method) => {
        this.sent.push(method);
        await this.beforeAnswer?.(method);
        return this.answers?.[method] ?? {};
      },
    });
  }
  getURL() {
    return this.url;
  }
  /** Commits at once, as Electron reports it. */
  async loadURL(url) {
    this.loads.push(url);
    this.request(url);
    this.navigate(url);
  }
  request(url) {
    this.emit('did-start-navigation', { url, isMainFrame: true, isSameDocument: false }, url, false, true);
  }
  navigate(url) {
    this.url = url;
    this.emit('did-navigate', {}, url, 200, 'OK');
    this.emit('did-finish-load');
  }
  reload() {
    this.reloads += 1;
    this.navigate(this.url);
  }
  setBackgroundThrottling(on) {
    this.throttled = on;
  }
  isDestroyed() {
    return this.destroyed;
  }
  isOffscreen() {
    return false;
  }
  isCrashed() {
    return false;
  }
  isLoadingMainFrame() {
    return false;
  }
  isCurrentlyAudible() {
    return false;
  }
  setWindowOpenHandler() {}
  getUserAgent() {
    return 'Fixture/1.0';
  }
  getTitle() {
    return '';
  }
  getZoomFactor() {
    return 1;
  }
  setZoomFactor() {}
  async insertCSS() {
    return '';
  }
  async executeJavaScript() {}
  async executeJavaScriptInIsolatedWorld() {
    return { editedFields: false, challenge: false };
  }
  send() {}
  close() {
    this.destroy();
  }
  destroy() {
    if (this.destroyed) return;
    this.destroyed = true;
    this.emit('destroyed');
  }
}

class FakeWindow extends EventEmitter {
  constructor() {
    super();
    this.webContents = new FakeGuest();
    this.destroyed = false;
    this.webContents.once('destroyed', () => this.destroy());
  }
  isDestroyed() {
    return this.destroyed;
  }
  destroy() {
    if (this.destroyed) return;
    this.destroyed = true;
    this.webContents.destroy();
    this.emit('closed');
  }
  getContentSize() {
    return [800, 600];
  }
  setContentSize() {}
  // As the window and the view of a page shown natively.
  contentView = { children: [], addChildView() {}, removeChildView() {} };
  isVisible() {
    return true;
  }
  setBounds() {}
  setBackgroundColor() {}
}

const unused = new Proxy(() => {}, {
  get: (_target, key) => (key === Symbol.toPrimitive ? () => '' : key === 'then' ? undefined : unused),
  apply: () => unused,
});
globalThis.__handedOverElectron = {
  BrowserWindow: FakeWindow,
  BaseWindow: FakeWindow,
  app: { getPath: () => '', getAppPath: () => '', isPackaged: false, isHardwareAccelerationEnabled: () => false },
  screen: Object.assign(new EventEmitter(), { getPrimaryDisplay: () => ({ scaleFactor: 1 }) }),
  WebContentsView: FakeWindow,
};
const UNUSED = [
  'session',
  'shell',
  'ipcMain',
  'nativeImage',
  'clipboard',
  'dialog',
  'webContents',
  'net',
  'safeStorage',
  'nativeTheme',
  'powerMonitor',
  'desktopCapturer',
  'sharedTexture',
  'MessageChannelMain',
  'Menu',
];
globalThis.__handedOverUnused = unused;
registerHooks({
  resolve: (specifier, context, next) =>
    specifier === 'electron'
      ? {
          url:
            'data:text/javascript,' +
            Object.keys(globalThis.__handedOverElectron)
              .map((name) => `export const ${name}=globalThis.__handedOverElectron.${name};`)
              .concat(UNUSED.map((name) => `export const ${name}=globalThis.__handedOverUnused;`))
              .join(''),
          shortCircuit: true,
        }
      : next(specifier, context),
});

const { createHostHandedOverPages } = await import('./host.ts');
const { createBrowserGuestLifecycle } = await import('./guest-lifecycle.ts');
const { createBrowserGuestCdp } = await import('./cdp.ts');
const { createBrowserDisplayTracking } = await import('./display-tracking.ts');
const { BrowserGuestStateStore, browserDocumentId, browserLoadId } = await import('./host-state.ts');
const { createBrowserPageIdentityStore } = await import('./page-identity.ts');
const { reclaimIdleUserSessions } = await import('./page-power.ts');
const { BrowserSessionRegistry } = await import('./session-registry.ts');
const { createTabTargeting } = await import('./tabs-target.ts');
const { BACKGROUND_PAGE_IDLE_MS } = await import('./tab-policy.ts');
const { DESKTOP_IPC } = await import('../../shared/contract.ts');
const { createBrowserPartViews } = await import('./part-views.ts');
const { createBrowserHostPages } = await import('./host-pages.ts');
const { createBrowserHostPresentation } = await import('./host-presentation.ts');
const { createBrowserLocalPageControl } = await import('./local-page-control.ts');
const { createBrowserHostAgent, fillBoundLogin, handoffPageFacts } = await import('./host-agent.ts');
const { createBrowserCredentialFill } = await import('./credential-autofill.ts');
const { pageAsksForSignIn } = await import('./imported-sign-in.ts');
const { browserCredentialFillHost } = await import('./credential-fill-host.ts');
const { secretInputs } = await import('../secret-input.ts');
const { loginTakeoverOf } = await import('./login-takeover-snapshot.ts');
const { createTakeoverFeed } = await import('../takeover-feed.ts');
const { createTakeoverGate } = await import('../takeover-gate.ts');
const { createTakeoverState } = await import('../takeover-state.ts');

const LOGIN = 'https://login.test/start';
const flush = () => new Promise((resolve) => setImmediate(resolve));

/** Session 's' whose agent drove a page of its own, fenced as every page it drives. */
async function rig(onChanged) {
  const window = new FakeWindow();
  const shellSent = [];
  window.webContents.send = (channel, ...args) => shellSent.push([channel, ...args]);
  const state = new BrowserGuestStateStore();
  const sessions = new BrowserSessionRegistry();
  const cdp = createBrowserGuestCdp({ state, interceptFetchPatterns: () => [], matchInterceptRule: () => undefined });
  const display = createBrowserDisplayTracking(sessions);
  const settled = [];
  const settle = { waitForLoadSettle: async (guest) => settled.push(guest) };
  const lifecycle = createBrowserGuestLifecycle({
    window,
    partitionSession: {},
    state,
    sessions,
    cdp,
    urlPolicy: {},
    isBackgroundBusy: () => false,
    onGuest: (guest) => display.power.track(guest),
    waitForLoadSettle: settle.waitForLoadSettle,
  });
  const tabs = createTabTargeting({
    visibleGuests: (sessionId) => sessions.visibleGuests(sessionId),
    backgroundPages: (sessionId) => sessions.backgroundPages(sessionId),
    backgroundEntryByPageId: lifecycle.backgroundEntryByPageId,
    ensureOffscreen: lifecycle.ensureOffscreen,
    pageId: (guest) => state.pageId(guest),
    selectGuest: (sessionId, guest) => sessions.selectGuest(sessionId, guest),
  });
  const changed = [];
  let siteChanged;
  const unpictured = new Set();
  const store = createBrowserPageIdentityStore({ onChange: (origin) => siteChanged(origin) });
  const pageIdentity = {
    store,
    watch: (watcher) => {
      siteChanged = watcher;
    },
    handOver: (guest) => {
      unpictured.add(guest);
      return () => unpictured.delete(guest);
    },
  };
  const documents = {
    collect: async (guest) => {
      guest.reads = (guest.reads ?? 0) + 1;
      const form = guest.form ?? { asks: false };
      await guest.answering;
      return [form];
    },
  };
  const handedOver = createHostHandedOverPages({
    base: { state, sessions, cdp, display, documents, settle, urlPolicy: {}, pageIdentity },
    tabs,
    lifecycle,
    retainGuest: () => {},
    changed: (sessionId, takeover) => {
      changed.push([sessionId, takeover]);
      onChanged?.(sessionId, takeover);
    },
  });
  const reclaim = () => {
    lifecycle.reclaimIdleBackgroundPages();
    reclaimIdleUserSessions({
      sessions,
      power: display.power,
      isBackgroundBusy: () => false,
      holdsPage: (guest, sessionId) => state.holdsUnfinishedWork(guest, sessions.turnLive(sessionId)),
      downloading: () => false,
      unload: (sessionId) => lifecycle.releaseSession(sessionId, true),
    });
  };
  const page = await lifecycle.ensureGuest('s', { reveal: false });
  await page.loadURL('https://app.test/');
  sessions.beginTurn('s', 1);
  await cdp.guestDebugger(page);
  cdp.drive(page)();
  await cdp.waitForWebAuthn(page);
  sessions.setAgentPage('s', page, 1);
  page.loads.length = 0;
  /** A window the page opens, attached as Electron creates it. */
  const popup = async (opener, url) => {
    const child = new FakeWindow();
    child.webContents.url = url;
    opener.emit('did-create-window', child, { url });
    await flush();
    return child.webContents;
  };
  const takeover = { id: 't1', tab: state.pageId(page), url: LOGIN, login: true };
  const fenced = (guest) => cdp.isWebAuthnSuppressed(guest);
  return {
    state,
    sessions,
    cdp,
    display,
    lifecycle,
    handedOver,
    unpictured,
    reclaim,
    page,
    popup,
    takeover,
    fenced,
    settled,
    shellSent,
    store,
    last: () => changed.at(-1)?.[1],
  };
}

test('the icon the browser reads after the hand-over started reaches its state', async () => {
  const h = await rig();
  h.handedOver.capture('s', h.takeover);
  assert.equal('favicon' in h.last(), false);
  h.store.update(LOGIN, { favicon: 'data:image/png;base64,AAAA' });
  assert.equal(h.last().favicon, 'data:image/png;base64,AAAA');
});

test('a hand-over longer than every idle limit keeps the tab and its popup loaded and unthrottled, with no panel on them', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: Date.now() });
  const h = await rig();
  const idle = await h.lifecycle.ensureGuest('idle', { reveal: false });
  h.handedOver.capture('s', h.takeover);
  assert.equal((await h.handedOver.open('s', h.takeover)).status, 'shown');
  const popup = await h.popup(h.page, 'https://idp.test/');
  // The turn is stopped or over while the page is still the user's.
  h.sessions.finishTurn('s', 1);
  for (let minute = 0; minute < 15; minute += 1) {
    t.mock.timers.tick(60_000);
    h.reclaim();
  }
  assert.equal(idle.destroyed, true, 'an idle session is unloaded meanwhile');
  for (const guest of [h.page, popup]) {
    assert.equal(guest.destroyed, false);
    assert.equal(guest.throttled, false);
    assert.equal(guest.reloads, 0);
  }
  assert.deepEqual(h.page.loads, []);
  assert.deepEqual([...h.unpictured], [h.page, popup], 'no picture is made of either');
  h.handedOver.end('s', 't1', false);
  assert.equal(h.unpictured.size, 0);
  assert.equal(h.page.throttled, true);
  popup.destroy();
  t.mock.timers.tick(BACKGROUND_PAGE_IDLE_MS + 60_000);
  h.reclaim();
  assert.equal(h.page.destroyed, true, 'and idle like any other afterwards');
});

test('Chromium has taken the passkey fence down on the tab and its popups before the page is shown, and has it up again after', async () => {
  const h = await rig();
  const popup = await h.popup(h.page, 'https://idp.test/');
  h.cdp.suppressWebAuthn(popup);
  await h.cdp.waitForWebAuthn(popup);
  assert.deepEqual([h.fenced(h.page), h.fenced(popup)], [true, true]);
  const answer = Promise.withResolvers();
  popup.beforeAnswer = (method) => (method === 'WebAuthn.disable' ? answer.promise : undefined);
  h.handedOver.capture('s', h.takeover);
  let shown = false;
  const opening = h.handedOver.open('s', h.takeover).then(() => {
    shown = true;
  });
  for (let turn = 0; turn < 5; turn += 1) await flush();
  assert.equal(shown, false);
  assert.equal(h.shellSent.length, 0, 'no panel is asked for yet');
  answer.resolve();
  await opening;
  assert.deepEqual([h.fenced(h.page), h.fenced(popup)], [false, false]);
  assert.deepEqual(h.shellSent.at(-1), [
    DESKTOP_IPC.browserOpenRequested,
    { sessionId: 's', reveal: true, handoff: true, tabId: h.state.pageId(h.page) },
  ]);
  const later = await h.popup(h.page, 'https://idp.test/passkey');
  assert.equal(h.fenced(later), false);
  h.handedOver.end('s', 't1', true);
  for (const guest of [h.page, popup, later]) {
    await h.cdp.waitForWebAuthn(guest);
    assert.equal(h.fenced(guest), true);
  }
});

test("a tab the user closed comes back under its id at the sign-in address, beside or in place of the session's other tabs", async () => {
  for (const others of [false, true]) {
    const h = await rig();
    if (others) h.lifecycle.ensureOffscreen('s', 'research').guest.url = 'https://news.test/';
    const id = h.takeover.tab;
    h.handedOver.capture('s', h.takeover);
    await h.handedOver.open('s', h.takeover);
    h.page.destroy();
    assert.equal(h.last().tabGone, true);
    assert.deepEqual(await h.handedOver.open('s', h.takeover), { status: 'shown', tabId: id });
    const guest = h.sessions.liveGuest('s');
    assert.equal(guest.url, LOGIN);
    assert.equal(h.state.pageId(guest), id);
    assert.deepEqual(h.last(), { id: 't1', opened: true });
    assert.equal(guest.throttled, false);
  }
});

/** The core's takeover requests over the real gate, feed and state, and the pane's own input. */
async function wired() {
  const gate = createTakeoverGate();
  const published = [];
  const h = await rig((sessionId, takeover) => takeovers.pageChanged(sessionId, takeover));
  const browser = {
    openTakeoverPage: (sessionId, page) => h.handedOver.open(sessionId, page),
    endTakeoverPage: (sessionId, id, done) => h.handedOver.end(sessionId, id, done),
  };
  const takeovers = createTakeoverState({
    gate,
    loginOf: loginTakeoverOf,
    ready: (sessionId, id) => gate.ready(sessionId, id),
    browser: () => browser,
    ensureBrowser: async () => browser,
    capture: (sessionId, page) => {
      h.handedOver.capture(sessionId, page);
      return true;
    },
    // As the card changes: the state of its start is told twice.
    publish: ({ s: state }) => {
      if (state?.opened !== published.at(-1)) published.push(state?.opened);
    },
    tell() {},
    onOpenFailed: (_sessionId, _id, message) => assert.fail(message),
  });
  const feed = createTakeoverFeed(takeovers.onState);
  const { tab, url } = h.takeover;
  const ask = (id, takeover = { purpose: 'login', url }) => {
    const params = { kind: 'takeover', threadId: 's', takeover: { surface: 'browser', tab, ...takeover } };
    feed.onEvent({ type: 'serverRequest', request: { id, params: { ...params, card: { id: `itm_${id}` } } } });
  };
  const done = (requestId) => {
    const resolution = { kind: 'decided', decision: { approved: true } };
    feed.onEvent({ type: 'serverRequestResolved', params: { requestId, resolution } });
  };
  const pane = createBrowserLocalPageControl({
    currentGuest: (sessionId) => h.sessions.currentGuest(sessionId),
    state: h.state,
    retainGuest() {},
    queue: { executeLocal: async () => {}, interruptForLocal() {} },
    control: async () => {},
    bounded: (work) => work,
  });
  const input = (guest, fields) => pane('s', { documentId: browserDocumentId(h.state, guest), ...fields });
  const settle = async () => {
    for (let turn = 0; turn < 5; turn += 1) await flush();
  };
  return { ...h, gate, published, ask, done, input, settle };
}
const HOVER = { type: 'pointer', phase: 'mouseMoved', buttons: 0 };

test('a sign-in the open panel already shows is opened with its request, and one it comes to show as it does', async () => {
  const h = await wired();
  h.display.setPanelActive(h.page, true, true);
  h.shellSent.length = 0;
  h.ask('a1');
  assert.throws(() => h.gate.assertFree('s'), /the user has taken over/);
  await h.settle();
  assert.deepEqual(h.published, [false, true]);
  assert.equal(h.fenced(h.page), false);
  const popup = await h.popup(h.page, 'https://accounts.google.com/v3/signin/identifier');
  popup.navigate('https://accounts.google.com/v3/signin/rejected');
  assert.equal(h.last().refusedProvider, 'Google');
  h.done('a1');
  h.gate.assertFree('s');
  assert.equal(h.fenced(h.page), true, 'the agent has it back');

  // Mounted, but nothing the user sees: another session's chat, a hidden window.
  h.display.setPanelActive(h.page, true, false);
  h.published.length = 0;
  h.ask('a2');
  h.page.navigate(LOGIN);
  await h.settle();
  assert.deepEqual(h.published, [false]);
  h.display.setPanelActive(h.page, true, true);
  await h.settle();
  assert.deepEqual(h.published, [false, true]);
  assert.deepEqual([h.shellSent, h.page.loads, h.page.reloads], [[], [], 0], 'nothing is shown, loaded or focused');
});

test('a saved login fills the page its request was bound to once that counts as opened by being in view, and is no act of the user', async (t) => {
  const h = await wired();
  const fillId = 'secret_in-view-0123456789';
  t.after(() => secretInputs.discard(fillId));
  await h.page.loadURL(LOGIN);
  h.display.setPanelActive(h.page, true, true);
  h.page.answers = {
    'Page.getFrameTree': { frameTree: { frame: { id: 'main', loaderId: 'L1' } } },
    'Page.createIsolatedWorld': { executionContextId: 7 },
    'DOM.resolveNode': { object: { objectId: 'node' } },
    'Runtime.callFunctionOn': { result: { value: { filled: true, usernameFilled: true } } },
  };
  const { state, sessions, cdp, lifecycle } = h;
  const used = [];
  const useCredential = async (url, id, fill) => {
    used.push([url, id]);
    return fill({ username: 'data-team', password: 'S3NT1NEL-in-view' });
  };
  const agent = createBrowserHostAgent({
    hostId: 'host',
    base: {
      ...{ state, sessions, cdp, profileImporter: { useCredential } },
      ...{ partition: unused, linkedSignIns: unused, pageIdentity: unused },
      ...{ commandChains: new Map(), pendingReads: new Map() },
    },
    tools: {
      snapshots: unused,
      credentialFill: createBrowserCredentialFill(browserCredentialFillHost(state, cdp, sessions)),
    },
    ...{ lifecycle, tabs: unused, taskLifecycle: unused, retainGuest() {} },
  });
  secretInputs.bind(fillId, {
    ...{ sessionId: 's', pageId: h.takeover.tab, document: 'main:L1', loadId: browserLoadId(state, h.page) },
    ...{ origin: 'https://login.test', form: 'login', targets: [{ node: 42, type: 'password' }] },
  });
  h.ask('a1');
  await h.settle();
  assert.deepEqual(h.last(), { id: 'itm_a1', opened: true, inView: true });
  assert.deepEqual(await agent.loginFill('s', fillId, 'c1'), { usernameFilled: true, passwordFilled: true });
  assert.deepEqual(used, [[LOGIN, 'c1']]);
  await h.settle();
  assert.deepEqual(h.last(), { id: 'itm_a1', opened: true, inView: true });
  await h.input(h.page, { type: 'text', text: 'me' });
  await h.settle();
  assert.deepEqual(h.last(), { id: 'itm_a1', opened: true });
});

test('scrolling the page is only looking, in the pane, a native view or on a phone; a press, a tap or typing in it acts', async () => {
  const h = await wired();
  const { state, sessions, cdp, display } = h;
  const window = new FakeWindow();
  const interrupted = [];
  const base = {
    ...{ state, sessions, cdp, display, nativeView: true, urlPolicy: {}, sendToRenderer() {} },
    ...{ partition: unused, ensurePartitionReady() {}, settle: unused, displayTextures: unused, leave: unused },
    ...{ pageIdentity: unused, linkedSignIns: unused, urls: unused },
    ...{ isBackgroundBusy: () => false, isForegroundBusy: () => false },
    views: createBrowserPartViews({ sessions, pageId: (guest) => state.pageId(guest), mainWindow: window }),
  };
  const { lifecycle, retainGuest } = createBrowserHostPages({
    ...{ window, base },
    interruptForLocal: (_command, reason, pointer) => interrupted.push([reason, pointer]),
  });
  const { remote } = createBrowserHostPresentation({
    ...{ window, base, lifecycle, retainGuest, tools: unused, emulationOwner: unused },
  });
  const page = lifecycle.ensureOffscreen('s', 'sign-in').guest;
  await page.loadURL(LOGIN);
  sessions.selectGuest('s', page);
  display.setPanelActive(page, true, true);

  const at = { x: 10, y: 10 };
  const wheel = { type: 'wheel', ...at, deltaX: 0, deltaY: 40 };
  const button = { button: 'left', buttons: 1, modifiers: 0, clickCount: 1 };
  const press = { type: 'pointer', phase: 'mousePressed', ...at, ...button };
  const text = { type: 'text', text: 'me' };
  const pane = (input) => h.input(page, input);
  const phone = (input) => remote.remoteBrowserControl('s', { documentId: browserDocumentId(state, page), ...input });
  const native = (...types) => {
    for (const type of types) page.emit('input-event', {}, { type, modifiers: [] });
  };
  const looks = [
    () => pane(wheel),
    () => phone(wheel),
    () => native('mouseWheel', 'gestureScrollBegin'),
    () => native('touchStart', 'gestureTapDown', 'gestureScrollBegin', 'touchMove', 'touchEnd'),
    () => native('touchStart', 'gestureScrollBegin', 'touchStart', 'touchEnd', 'touchEnd'),
    () => native('touchStart', 'touchCancel'),
  ];
  const acts = [
    ...[() => pane(press), () => pane(text), () => phone(press), () => phone(text)],
    ...[() => native('mouseDown', 'mouseUp'), () => native('rawKeyDown')],
    () => native('touchStart', 'gestureTapDown', 'touchEnd'),
  ];
  for (const [turn, act] of acts.entries()) {
    const id = `scroll${turn}`;
    h.ask(id, { purpose: 'login', url: LOGIN, tab: state.pageId(page) });
    await h.settle();
    for (const look of looks) {
      await look();
      await h.settle();
      assert.deepEqual(h.last(), { id: `itm_${id}`, opened: true, inView: true }, String(look));
    }
    await act();
    await h.settle();
    assert.deepEqual(h.last(), { id: `itm_${id}`, opened: true }, String(act));
    h.done(id);
  }
  assert.deepEqual(
    interrupted.slice(0, 4),
    [
      ['pointer', undefined],
      ['pointer', undefined],
      ['pointer', true],
      ['pointer', true],
    ],
    'the agent is still interrupted by a scroll'
  );
});

test("the user's own input opens a sign-in nothing here shows; pointing at it, or the agent driving it, does not", async () => {
  const h = await wired();
  h.ask('a1');
  h.sessions.selectGuest('s', h.page);
  const release = h.display.power.drive(h.page);
  h.cdp.drive(h.page)();
  release();
  await h.input(h.page, HOVER);
  await h.input(h.page, { type: 'resize', width: 800, height: 600 });
  await h.settle();
  assert.deepEqual(h.published, [false]);
  await h.input(h.page, { type: 'text', text: 'me' });
  await h.settle();
  assert.deepEqual(h.published, [false, true]);
  h.done('a1');

  h.published.length = 0;
  h.ask('a2');
  const popup = await h.popup(h.page, 'https://idp.test/');
  h.sessions.selectGuest('s', popup);
  await h.input(popup, { type: 'key', key: 'a' });
  await h.settle();
  assert.deepEqual(h.published, [false, true], 'its popup counts');
  assert.deepEqual([h.shellSent, h.page.loads, h.page.reloads], [[], [], 0]);
});

test('a tab closed before its hand-over started answers to its id again once it is open', async () => {
  const h = await rig();
  h.page.destroy();
  h.handedOver.capture('s', h.takeover);
  assert.deepEqual(await h.handedOver.open('s', h.takeover), { status: 'shown', tabId: h.takeover.tab });
  h.handedOver.end('s', 't1', true);
  assert.equal(h.state.pageId(h.sessions.liveGuest('s')), h.takeover.tab);
});

test('a crash is told, and the page is loaded again at its address only when the user asks', async () => {
  const h = await rig();
  h.handedOver.capture('s', h.takeover);
  await h.handedOver.open('s', h.takeover);
  h.page.emit('render-process-gone', {}, { reason: 'crashed', exitCode: 1 });
  assert.equal(h.last().tabGone, true);
  await flush();
  assert.deepEqual([h.page.loads, h.page.reloads], [[], 0]);
  assert.equal((await h.handedOver.open('s', h.takeover)).status, 'shown');
  assert.deepEqual(h.page.loads, [LOGIN]);
  assert.deepEqual(h.last(), { id: 't1', opened: true });
});

test("a refusal inside the page's popup reaches the card, and an address the browser may not open does not load", async () => {
  const h = await rig();
  h.handedOver.capture('s', h.takeover);
  await h.handedOver.open('s', h.takeover);
  const popup = await h.popup(h.page, 'https://accounts.google.com/v3/signin/identifier');
  popup.navigate('https://accounts.google.com/v3/signin/rejected?rrk=46');
  assert.deepEqual(h.last(), { id: 't1', opened: true, refusedProvider: 'Google' });
  h.handedOver.end('s', 't1', false);
  const bad = { ...h.takeover, id: 't2', tab: 'p99', url: 'http://login.test/' };
  h.handedOver.capture('s', bad);
  const result = await h.handedOver.open('s', bad);
  assert.equal(result.status, 'failed');
  assert.match(result.message, /HTTPS/);
});

test('a sign-in finished in another tab reloads the page once, and the agent reads it only after', async () => {
  const h = await rig();
  h.state.for(h.page).requestTypes.follow('Network.requestWillBeSent', {
    requestId: '1',
    type: 'Document',
    request: { url: 'https://app.test/', method: 'GET' },
  });
  h.handedOver.capture('s', h.takeover);
  await h.handedOver.open('s', h.takeover);
  const other = h.lifecycle.ensureOffscreen('s', 'other').guest;
  other.navigate('https://app.test/home');
  h.state.for(h.page).userInput = true;
  h.handedOver.end('s', 't1', true);
  await h.handedOver.settled('s');
  assert.equal(h.page.reloads, 1);
  assert.deepEqual(h.settled, [h.page]);
});

/** An import stored these cookies (their scopes; the values stay with the jar). */
const importInto = (h, cookies, automatic = false) => h.handedOver.signInsImported({ cookies, automatic });
const ANY_GOOGLE = { domain: '.google.com', path: '/', secure: true };
const GOOGLE_STEP = 'https://accounts.google.com/v3/signin/identifier';
const turns = async () => {
  for (let turn = 0; turn < 5; turn += 1) await flush();
};

/** The session's agent page and a tab of the user's own, both waiting at Google's first step. */
async function twoLogins() {
  const h = await rig();
  const own = h.lifecycle.ensureOffscreen('mine', 'own').guest;
  for (const guest of [h.page, own]) {
    guest.request(GOOGLE_STEP);
    guest.navigate(GOOGLE_STEP);
    guest.form = { asks: true };
    guest.loads.length = 0;
  }
  return { ...h, own };
}

test('each login page is decided by itself: one slow to answer holds no other back', async () => {
  const h = await twoLogins();
  const answer = Promise.withResolvers();
  h.own.answering = answer.promise;
  const importing = importInto(h, [ANY_GOOGLE]);
  await turns();
  // The user types in the page that answered at once, while the other one is still being read.
  h.state.personActed(h.page);
  h.state.for(h.page).userEdits = true;
  const typedAt = h.page.loads.length;
  answer.resolve();
  await importing;
  assert.equal(h.page.loads.length, typedAt, 'what was typed meanwhile stays');
  assert.deepEqual([typedAt, h.own.loads.length], [1, 1]);
});

test('whatever happens on a page while it is read keeps it, a command that came and went included', async () => {
  const bindingId = 'secret_while-read-0123456789';
  for (const [name, happens] of [
    ['typing', (h) => (h.state.for(h.page).userEdits = true)],
    ['a press', (h) => h.state.personActed(h.page)],
    ['a navigation', (h) => h.page.navigate(GOOGLE_STEP)],
    ['the next step', (h) => (h.page.url = 'https://accounts.google.com/v3/signin/challenge/totp')],
    ['a dialog', (h) => (h.state.for(h.page).pendingDialog = { type: 'confirm', message: '' })],
    ['a command', (h) => h.display.power.drive(h.page)()],
    ['a card', (h) => bindCard(h, bindingId)],
  ]) {
    const h = await twoLogins();
    const answer = Promise.withResolvers();
    h.page.answering = answer.promise;
    const importing = importInto(h, [ANY_GOOGLE]);
    await turns();
    happens(h);
    answer.resolve();
    await importing;
    secretInputs.discard(bindingId);
    assert.deepEqual(h.page.loads, [], name);
  }
});

/** The page is what a secret card (`secret_bind`) fills. */
function bindCard(h, id, extra = {}) {
  secretInputs.bind(id, {
    ...{ sessionId: 's', pageId: h.state.pageId(h.page), document: 'main:L1', loadId: browserLoadId(h.state, h.page) },
    ...{ origin: 'https://accounts.google.com', form: 'login', targets: [{ node: 42, type: 'password' }], ...extra },
  });
}

test('a page a secret card is open for, or fills now, is not opened again until the card is gone', async (t) => {
  const id = 'secret_open-card-0123456789';
  t.after(() => secretInputs.discard(id));
  for (const extra of [{}, { form: 'otp', targets: [{ node: 7, type: 'text' }] }]) {
    const h = await twoLogins();
    bindCard(h, id, extra);
    await importInto(h, [ANY_GOOGLE]);
    assert.deepEqual(h.page.loads, []);
    secretInputs.discard(id);
    const filled = secretInputs.fillOn(h.state.pageId(h.page));
    await importInto(h, [ANY_GOOGLE]);
    assert.deepEqual(h.page.loads, []);
    filled();
    await importInto(h, [ANY_GOOGLE]);
    assert.equal(h.page.loads.length, 1);
  }
  const h = await twoLogins();
  bindCard(h, id, { loadId: 'earlier' });
  await importInto(h, [ANY_GOOGLE]);
  assert.equal(h.page.loads.length, 1, 'a card for an earlier document cannot fill this one');
});

/** The login card of `h.takeover` offers a saved login; `press` is its button. */
async function offerLogin(h, id, result = { filled: true, usernameFilled: true }) {
  const filled = [];
  const loadId = (guest) => browserLoadId(h.state, guest);
  const inspect = async (guest) => ({ document: loadId(guest), targets: [{ node: 42, type: 'password' }] });
  const facts = {
    guest: () => h.page,
    pageId: (guest) => h.state.pageId(guest),
    document: async (guest) => loadId(guest),
  };
  const { accounts } = await handoffPageFacts(
    { ...facts, loadId, inspect, accounts: async () => [{ id: 'c1', label: 'd•••m' }] },
    's',
    'login_accounts',
    { url: h.page.url, request_id: id }
  );
  assert.equal(accounts.length, 1);
  const press = (during) =>
    fillBoundLogin(
      {
        pageById: (_session, pageId) => (pageId === h.takeover.tab ? h.page : null),
        useCredential: async (_url, _id, use) => {
          await during?.();
          return use({ username: 'data-team', password: 'made-up' });
        },
        fill: async (guest, { document, guard }) => {
          guard();
          filled.push([guest.url, document]);
          return result;
        },
        asksForSignIn: (guest) => pageAsksForSignIn(guest, async () => [guest.form]),
        ...{ loadId, inspect },
      },
      ...['s', id, 'c1']
    );
  return { filled, press };
}
const PAGE_CHANGED = { usernameFilled: false, passwordFilled: false, reason: 'page-changed' };
const FILLED = { usernameFilled: true, passwordFilled: true };

test('a sign-in whose card offers a saved login opens again, refused or not, and the offer fills the page it opened', async (t) => {
  const id = 'secret_offer-0123456789';
  t.after(() => secretInputs.discard(id));
  const REFUSED = 'https://accounts.google.com/v3/signin/rejected';
  for (const refused of [false, true]) {
    const h = await twoLogins();
    h.handedOver.capture('s', { ...h.takeover, url: GOOGLE_STEP });
    const { filled, press } = await offerLogin(h, id);
    if (refused) h.page.url = REFUSED;
    await importInto(h, [ANY_GOOGLE]);
    assert.deepEqual(h.page.loads, [GOOGLE_STEP]);
    // Its site goes on to the password step, or to another site.
    h.page.navigate('https://evil.test/login');
    assert.deepEqual(await press(), PAGE_CHANGED);
    h.page.navigate(GOOGLE_STEP);
    assert.deepEqual(await press(), FILLED);
    assert.deepEqual(filled, [[GOOGLE_STEP, browserLoadId(h.state, h.page)]]);
  }
  // Only an import renews it.
  const h = await twoLogins();
  const { press } = await offerLogin(h, id);
  h.page.request(GOOGLE_STEP);
  h.page.navigate(GOOGLE_STEP);
  assert.deepEqual(await press(), PAGE_CHANGED);
});

test('a renewed offer fills only a page that asks for a sign-in, and once pressed only that page', async (t) => {
  const id = 'secret_offer-0123456789';
  t.after(() => secretInputs.discard(id));
  const h = await twoLogins();
  h.page.request(LOGIN);
  h.page.navigate(LOGIN);
  h.handedOver.capture('s', { ...h.takeover, url: LOGIN });
  const { filled, press } = await offerLogin(h, id, { filled: false });
  await importInto(h, [{ domain: 'login.test', path: '/', secure: true }]);
  assert.deepEqual(h.page.loads, [LOGIN]);
  // The imported sign-in went on into the site, which has a field for a password too.
  h.page.navigate('https://login.test/settings');
  h.page.form = { asks: false };
  assert.deepEqual(await press(), PAGE_CHANGED);
  assert.deepEqual(filled, []);
  h.page.navigate(LOGIN);
  h.page.form = { asks: true };
  assert.equal((await press()).reason, 'password-field-unavailable');
  assert.equal(filled.length, 1);
  h.page.request(LOGIN);
  h.page.navigate(LOGIN);
  assert.deepEqual(await press(), PAGE_CHANGED);
  assert.equal(filled.length, 1);
});

test('a saved login on its way into the page keeps it, one that got there while the page was read included', async (t) => {
  const id = 'secret_offer-0123456789';
  t.after(() => secretInputs.discard(id));
  const h = await twoLogins();
  let offer = await offerLogin(h, id);
  assert.deepEqual(await offer.press(() => importInto(h, [ANY_GOOGLE])), FILLED);
  assert.deepEqual(h.page.loads, []);

  offer = await offerLogin(h, id);
  const answer = Promise.withResolvers();
  h.page.answering = answer.promise;
  const importing = importInto(h, [ANY_GOOGLE]);
  await turns();
  assert.deepEqual(await offer.press(), FILLED);
  answer.resolve();
  await importing;
  assert.deepEqual(h.page.loads, []);
});

test('a window opened blank that posted its sign-in opens again at its own address', async () => {
  const h = await twoLogins();
  h.page.request('');
  h.page.navigate(GOOGLE_STEP);
  await importInto(h, [ANY_GOOGLE]);
  assert.deepEqual(h.page.loads, [GOOGLE_STEP]);
});

test('an import that ends as the browser goes reads and loads nothing', async () => {
  const h = await twoLogins();
  const answer = Promise.withResolvers();
  h.page.answering = answer.promise;
  const importing = importInto(h, [ANY_GOOGLE]);
  await turns();
  h.handedOver.dispose();
  answer.resolve();
  await importing;
  const reads = h.page.reads;
  await importInto(h, [ANY_GOOGLE]);
  assert.deepEqual([h.page.loads, h.page.reads], [[], reads]);
});

test('only a cookie sent to the address to be opened opens it', async () => {
  const partitioned = (topLevelSite) => ({
    ...ANY_GOOGLE,
    partitionKey: { topLevelSite, hasCrossSiteAncestor: false },
  });
  for (const [cookie, loads] of [
    [{ ...ANY_GOOGLE, domain: 'mail.google.com', hostOnly: true }, 0],
    [{ ...ANY_GOOGLE, domain: 'google.com', hostOnly: true }, 0],
    [{ ...ANY_GOOGLE, path: '/drive' }, 0],
    [partitioned('https://news.test'), 0],
    [partitioned('https://google.com'), 1],
    [{ ...ANY_GOOGLE, domain: 'accounts.google.com', hostOnly: true }, 1],
    [ANY_GOOGLE, 1],
  ]) {
    const h = await twoLogins();
    await importInto(h, [cookie]);
    assert.equal(h.page.loads.length, loads, JSON.stringify(cookie));
  }
});

test('an address that gets no imported cookie gives way to the one it was sent on to', async () => {
  const h = await twoLogins();
  const oauth = 'https://accounts.google.com/o/oauth2/auth?client_id=1';
  h.page.request('https://app.test/auth/google');
  h.page.emit('did-redirect-navigation', { url: oauth, isMainFrame: true }, oauth, false, true);
  h.page.navigate(GOOGLE_STEP);
  await importInto(h, [ANY_GOOGLE]);
  assert.deepEqual(h.page.loads, [oauth]);
});

test("an automatic import opens a handed-over page and the running agent's again, never the user's own tabs", async () => {
  const h = await twoLogins();
  await importInto(h, [ANY_GOOGLE], true);
  assert.deepEqual([h.page.loads.length, h.own.loads.length], [1, 0]);
  h.sessions.finishTurn('s', 1);
  await importInto(h, [ANY_GOOGLE], true);
  assert.equal(h.page.loads.length, 1, 'its agent is done');
  h.handedOver.capture('s', h.takeover);
  await importInto(h, [ANY_GOOGLE], true);
  assert.equal(h.page.loads.length, 2);
  await importInto(h, [ANY_GOOGLE]);
  assert.equal(h.own.loads.length, 1, 'an import the user asked for may');
});

test('an import opens the login page again where its sign-in was sent from, and the agent sees a new document', async () => {
  const h = await rig();
  h.page.request('https://mail.google.com/mail/u/0/');
  h.page.navigate('https://accounts.google.com/v3/signin/identifier?continue=https%3A%2F%2Fmail.google.com%2F');
  h.page.form = { asks: true };
  h.handedOver.capture('s', h.takeover);
  await h.handedOver.open('s', h.takeover);
  // Google's password step is the same document under a new address.
  h.page.url = 'https://accounts.google.com/v3/signin/challenge/pwd';
  const imported = () => importInto(h, [ANY_GOOGLE]);
  const record = h.state.for(h.page);

  record.userEdits = true;
  h.page.form = { asks: true, edited: true };
  await imported();
  h.page.form = { asks: true };
  const release = h.display.power.drive(h.page);
  await imported();
  release();
  assert.deepEqual(h.page.loads, [], 'typed text and a running command keep the page');

  const before = browserDocumentId(h.state, h.page);
  await imported();
  assert.deepEqual(h.page.loads, ['https://mail.google.com/mail/u/0/']);
  assert.notEqual(browserDocumentId(h.state, h.page), before);
  assert.deepEqual(h.last(), { id: 't1', opened: true });

  // An agent's page with no hand-over; the user acts while the import looks at it.
  h.handedOver.end('s', 't1', false);
  h.page.navigate('https://accounts.google.com/v3/signin/identifier');
  h.page.loads.length = 0;
  const reading = imported();
  h.state.personActed(h.page);
  await reading;
  assert.deepEqual(h.page.loads, []);
  await imported();
  assert.equal(h.page.loads.length, 1);
});
