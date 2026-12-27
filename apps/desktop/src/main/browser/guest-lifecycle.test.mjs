import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { registerHooks } from 'node:module';
import test from 'node:test';

// Page windows without Electron: each window owns one page, records which
// listeners the lifecycle registers (in order), and tears down like Electron
// (destroying a window destroys its page, then reports `closed`).
const log = [];
let nextId = 1;

class FakeGuest extends EventEmitter {
  constructor() {
    super();
    this.id = nextId++;
    this.url = '';
    this.loads = [];
    this.zoom = 1;
    this.reloads = 0;
    this.destroyed = false;
    this.listenerOrder = [];
    this.navigationHistory = { length: () => 1 };
  }
  on(event, listener) {
    if (!this.registeringOnce) this.listenerOrder.push(event);
    return super.on(event, listener);
  }
  once(event, listener) {
    this.listenerOrder.push(`once:${event}`);
    this.registeringOnce = true;
    try {
      return super.once(event, listener);
    } finally {
      this.registeringOnce = false;
    }
  }
  getURL() {
    return this.url;
  }
  loadURL(url) {
    this.url = url;
    this.loads.push(url);
    return Promise.resolve();
  }
  isDestroyed() {
    return this.destroyed;
  }
  isLoadingMainFrame() {
    return false;
  }
  insertCSS() {
    return Promise.resolve('');
  }
  executeJavaScript() {
    return Promise.resolve();
  }
  setWindowOpenHandler(handler) {
    this.openHandler = handler;
  }
  getZoomFactor() {
    return this.zoom;
  }
  setZoomFactor(factor) {
    this.zoom = factor;
  }
  getTitle() {
    return `title ${this.id}`;
  }
  reload() {
    this.reloads += 1;
  }
  send(channel, payload) {
    log.push(['send', channel, payload]);
  }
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
  constructor(options) {
    super();
    this.options = options;
    this.webContents = new FakeGuest();
    this.destroyed = false;
    this.size = [options?.width ?? 0, options?.height ?? 0];
  }
  isDestroyed() {
    return this.destroyed;
  }
  destroy() {
    if (this.destroyed) return;
    this.destroyed = true;
    log.push(['destroy', this.webContents.id]);
    this.webContents.destroy();
    this.emit('closed');
  }
  getContentSize() {
    return this.size;
  }
  setContentSize(width, height) {
    this.size = [width, height];
  }
}

globalThis.__guestLifecycleElectron = { FakeWindow };
registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url:
            'data:text/javascript,const e=globalThis.__guestLifecycleElectron;' +
            'export const app={getPath:()=>"",getAppPath:()=>"",isPackaged:false,isHardwareAccelerationEnabled:()=>false};' +
            'export const screen={getPrimaryDisplay:()=>({scaleFactor:1.5})};' +
            'export const BrowserWindow=e.FakeWindow;export const BaseWindow=e.FakeWindow;export class WebContentsView{};',
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});

const { createBrowserGuestLifecycle } = await import('./guest-lifecycle.ts');
const { createBrowserGuestCdp } = await import('./cdp.ts');
const { createBrowserNativeViews } = await import('./native-view.ts');
const { createLeases } = await import('../host/browser-engine/lease.ts');
const { waitUntil } = await import('../../shared/core-src/runtime/shared/wait-until.test-support.mjs');

const { BrowserGuestStateStore } = await import('./guest-state.ts');
const { browserDocumentId } = await import('./host-state.ts');
const { BrowserSessionRegistry } = await import('./session-registry.ts');
const { DESKTOP_IPC } = await import('../../shared/contract.ts');

const flush = () => new Promise((resolve) => setImmediate(resolve));

function harness(overrides = {}) {
  log.length = 0;
  const shell = new FakeWindow();
  const shellAttachEvents = shell.webContents.listenerOrder;
  const state = new BrowserGuestStateStore();
  const sessions = new BrowserSessionRegistry();
  const cdpCalls = [];
  const cdp = {
    guestDebugger: (guest) => {
      cdpCalls.push(['guestDebugger', guest.id]);
      return overrides.cdpFailure ? Promise.reject(new Error(overrides.cdpFailure)) : Promise.resolve();
    },
    attachOpenedPage: (guest) => {
      cdpCalls.push(['attachOpenedPage', guest.id]);
      return Promise.resolve();
    },
    inheritDrive: (opener, popup) => {
      cdpCalls.push(['inheritDrive', opener.id, popup.id]);
    },
  };
  const guests = [];
  const popups = [];
  const surfaceRequests = [];
  const sendToShell = shell.webContents.send.bind(shell.webContents);
  shell.webContents.send = (channel, ...args) => {
    if (channel === DESKTOP_IPC.browserOpenRequested) surfaceRequests.push(args[0]);
    return sendToShell(channel, ...args);
  };
  const settles = [];
  const lifecycle = createBrowserGuestLifecycle({
    window: shell,
    partitionSession: {},
    state,
    sessions,
    cdp,
    urlPolicy: {},
    isBackgroundBusy: () => false,
    onGuest: (guest) => guests.push(guest),
    onPopup: (opener, popup, selected) => popups.push([opener.id, popup.id, selected]),
    waitForLoadSettle: (guest, timeoutMs) => {
      settles.push([guest.id, timeoutMs]);
      return overrides.settleFailure ? Promise.reject(new Error(overrides.settleFailure)) : Promise.resolve();
    },
    waitUntilShown: overrides.waitUntilShown,
  });
  return { shell, shellAttachEvents, state, sessions, cdpCalls, guests, popups, surfaceRequests, settles, lifecycle };
}

/** A popup the page `opener` opens, as Electron reports it (did-create-window). */
function openPopup(opener, url) {
  const child = new FakeWindow();
  opener.emit('did-create-window', child, { url });
  return child;
}

test('navigation the URL policy refuses is prevented and reported on the page', async () => {
  const h = harness();
  const guest = await h.lifecycle.ensureGuest('s1', { reveal: false });
  const navigate = (event, url) => {
    let prevented = false;
    guest.emit(event, { preventDefault: () => (prevented = true) }, url);
    return prevented;
  };
  assert.equal(navigate('will-navigate', 'about:blank'), false);
  assert.equal(navigate('will-navigate', 'https://example.com/'), false);
  assert.equal(navigate('will-redirect', 'file:///etc/passwd'), true);
  assert.equal(h.state.for(guest).networkFailures.length, 1);
  assert.match(h.state.for(guest).networkFailures[0], /^Blocked page navigation: /);
});

test('a popup past the session capacity is destroyed and reported on its opener', async () => {
  const h = harness();
  for (let index = 0; index < 6; index += 1) h.lifecycle.ensureOffscreen('s1', `agent-${index}`);
  const opener = h.sessions.backgroundPages('s1').get('agent-0').guest;
  const popup = openPopup(opener, 'https://example.com/a');
  assert.equal(popup.isDestroyed(), true);
  assert.equal(h.sessions.backgroundPages('s1').size, 6);
  assert.equal(h.popups.length, 0);
  assert.equal(h.state.for(opener).networkFailures.length, 1);
  assert.match(h.state.for(opener).networkFailures[0], /^Blocked popup creation: /);
  assert.throws(() => h.lifecycle.ensureOffscreen('s1', 'one-more'));
});

test('an unloaded session restores its pages: address, zoom, size, and selection', async () => {
  const h = harness();
  const primary = await h.lifecycle.ensureGuest('s1', { reveal: false });
  primary.url = 'https://example.com/primary';
  h.lifecycle.claimPage('s1', primary); // navigating a page makes it the user's, not a stand-in
  primary.zoom = 1.5;
  h.lifecycle.ensureOffscreen('s1', 'research');
  const research = h.sessions.backgroundPages('s1').get('research');
  research.guest.url = 'https://example.com/research';
  research.window.setContentSize(800, 600);
  research.keepAlive = true;
  h.lifecycle.ensureOffscreen('s1', 'blank');
  h.sessions.selectGuest('s1', research.guest);
  openPopup(primary, 'https://example.com/popup');
  h.sessions.backgroundPages('s1').get('popup-1').guest.url = 'https://example.com/popup';

  const ids = [primary, research.guest, h.sessions.backgroundPages('s1').get('popup-1').guest].map((guest) =>
    h.state.pageId(guest)
  );
  log.length = 0;
  h.lifecycle.releaseSession('s1', true);
  // Primary first, then the background pages in their registry order.
  assert.deepEqual(
    log.map(([kind, id]) => [kind, id]),
    [
      ['destroy', primary.id],
      ['destroy', research.guest.id],
      ['destroy', research.guest.id + 1],
      ['destroy', research.guest.id + 2],
    ]
  );
  assert.equal(h.sessions.liveGuest('s1'), null);
  assert.equal(h.sessions.backgroundPages('s1').size, 0);

  const before = h.cdpCalls.length;
  const restoring = h.lifecycle.restoreSession('s1');
  assert.equal(h.lifecycle.restoreSession('s1'), restoring);
  await restoring;
  const restoredPrimary = h.sessions.visibleGuests('s1')[0];
  assert.deepEqual(restoredPrimary.loads, ['about:blank', 'https://example.com/primary']);
  assert.equal(restoredPrimary.zoom, 1.5);
  // The blank scratch page had nothing to come back to.
  assert.deepEqual([...h.sessions.backgroundPages('s1').keys()], ['research', 'popup-1']);
  // Every page comes back under the id it had.
  assert.deepEqual(
    [
      restoredPrimary,
      h.sessions.backgroundPages('s1').get('research').guest,
      h.sessions.backgroundPages('s1').get('popup-1').guest,
    ].map((guest) => h.state.pageId(guest)),
    ids
  );
  const restoredResearch = h.sessions.backgroundPages('s1').get('research');
  assert.deepEqual(restoredResearch.guest.loads, ['about:blank', 'https://example.com/research']);
  assert.deepEqual(restoredResearch.window.getContentSize(), [800, 600]);
  assert.equal(restoredResearch.kind, 'agent');
  assert.equal(restoredResearch.keepAlive, true);
  const restoredPopup = h.sessions.backgroundPages('s1').get('popup-1');
  // A restored popup comes back as the person's own page, kept alive.
  assert.equal(restoredPopup.kind, 'user');
  assert.equal(restoredPopup.keepAlive, true);
  assert.equal(h.sessions.currentGuest('s1'), restoredResearch.guest);
  // Restored background pages attach only after their first document.
  assert.deepEqual(h.cdpCalls.slice(before), [['guestDebugger', restoredPrimary.id]]);
  restoredResearch.guest.emit('dom-ready');
  assert.deepEqual(h.cdpCalls.at(-1), ['guestDebugger', restoredResearch.guest.id]);
  // Nothing is left to restore.
  await h.lifecycle.restoreSession('s1');
  assert.equal(h.sessions.backgroundPages('s1').size, 2);
});

test('a restore whose page creation fails releases the partial set and keeps descriptors', async () => {
  const h = harness();
  const primary = await h.lifecycle.ensureGuest('s1', { reveal: false });
  primary.url = 'https://example.com/primary';
  h.lifecycle.claimPage('s1', primary); // navigating a page makes it the user's, not a stand-in
  h.lifecycle.ensureOffscreen('s1', 'research').guest.url = 'https://example.com/research';
  h.lifecycle.releaseSession('s1', true);
  const originalLoad = FakeGuest.prototype.loadURL;
  let failed = false;
  const usedDocuments = [];
  FakeGuest.prototype.loadURL = function (url) {
    // The first background page's blank commit fails once.
    if (!failed && url === 'about:blank' && h.sessions.backgroundPageForGuest('s1', this)) {
      failed = true;
      // The primary already made by this attempt holds a document id for good.
      usedDocuments.push(browserDocumentId(h.state, h.sessions.visibleGuests('s1')[0]));
      return Promise.reject(new Error('load aborted'));
    }
    return originalLoad.call(this, url);
  };
  try {
    await assert.rejects(h.lifecycle.restoreSession('s1'), { message: 'load aborted' });
  } finally {
    FakeGuest.prototype.loadURL = originalLoad;
  }
  assert.equal(h.sessions.liveGuest('s1'), null);
  assert.equal(h.sessions.backgroundPages('s1').size, 0);
  await h.lifecycle.restoreSession('s1');
  assert.equal(h.sessions.backgroundPages('s1').get('research').guest.url, 'https://example.com/research');
  assert.equal(usedDocuments.length, 1);
  const retried = browserDocumentId(h.state, h.sessions.visibleGuests('s1')[0]);
  assert.equal(retried.split(':')[0], usedDocuments[0].split(':')[0], 'the tab keeps its id');
  assert.notEqual(retried, usedDocuments[0], 'the retry never reuses a document id');
});

test('recoverCrashedGuest reloads a crashed page once and records a failed recovery', async () => {
  const h = harness();
  const guest = await h.lifecycle.ensureGuest('s1', { reveal: false });
  await h.lifecycle.recoverCrashedGuest(guest);
  assert.equal(guest.reloads, 0);
  h.state.markCrashed(guest, 'renderer crashed');
  await h.lifecycle.recoverCrashedGuest(guest);
  assert.equal(guest.reloads, 1);
  assert.equal(h.state.for(guest).fault, '');
  assert.equal(h.settles.length, 1);

  const failing = harness({ settleFailure: 'timed out' });
  const other = await failing.lifecycle.ensureGuest('s1', { reveal: false });
  failing.state.markCrashed(other, 'renderer crashed');
  await failing.lifecycle.recoverCrashedGuest(other);
  assert.equal(failing.state.for(other).fault, 'page recovery failed: timed out');

  const gone = harness();
  const dead = await gone.lifecycle.ensureGuest('s1', { reveal: false });
  gone.state.markCrashed(dead, 'renderer crashed');
  dead.destroy();
  await assert.rejects(gone.lifecycle.recoverCrashedGuest(dead), { message: 'browser page is unavailable' });
});

test('teardown destroys every page without folding a panel', async () => {
  const h = harness();
  const primary = await h.lifecycle.ensureGuest('s1', { reveal: false });
  primary.url = 'https://example.com/';
  const page = h.lifecycle.ensureOffscreen('s2', 'research');
  h.lifecycle.releaseSession('s1', true);
  const kept = await h.lifecycle.ensureGuest('s3', { reveal: false });
  log.length = 0;
  h.surfaceRequests.length = 0;
  h.lifecycle.destroyAllBackgroundPages();
  h.lifecycle.destroyAllPrimaryPages();
  assert.deepEqual(log, [
    ['destroy', page.guest.id],
    ['destroy', kept.id],
  ]);
  assert.deepEqual(h.surfaceRequests, []);
  assert.equal(h.sessions.allBackgroundEntries().length, 0);
  // Suspended sessions are forgotten with the pages.
  await h.lifecycle.restoreSession('s1');
  assert.equal(h.sessions.liveGuest('s1'), null);
});

test('agent-opened popups inherit drive and agent actor before attachOpenedPage; person popups do not', async () => {
  const h = harness();
  const opener = await h.lifecycle.ensureGuest('s1');
  h.cdpCalls.length = 0;

  h.state.for(opener).actor = 'agent';
  assert.equal(
    opener.openHandler({ url: 'https://accounts.google.com/o/oauth2', disposition: 'new-window' }).action,
    'allow'
  );
  const agentPopup = openPopup(opener, 'https://accounts.google.com/o/oauth2');
  assert.equal(h.state.peek(agentPopup.webContents)?.actor, 'agent');
  assert.deepEqual(h.cdpCalls, [
    ['inheritDrive', opener.id, agentPopup.webContents.id],
    ['attachOpenedPage', agentPopup.webContents.id],
  ]);

  h.cdpCalls.length = 0;
  h.state.for(opener).actor = 'person';
  h.state.for(opener).personDialogAnswerAt = Date.now();
  assert.equal(
    opener.openHandler({ url: 'https://accounts.google.com/signin', disposition: 'new-window' }).action,
    'allow'
  );
  const personPopup = openPopup(opener, 'https://accounts.google.com/signin');
  assert.equal(h.state.peek(personPopup.webContents)?.actor, undefined);
  assert.deepEqual(h.cdpCalls, [['attachOpenedPage', personPopup.webContents.id]]);
});

test('native PC input on an agent-held page reaches the page untouched, drops the lease and removes WebAuthn suppression; a failed removal does not block the agent afterwards', async () => {
  const shell = Object.assign(new FakeWindow(), {
    contentView: { children: [], addChildView() {}, removeChildView() {} },
    isVisible: () => true,
    isMinimized: () => false,
  });
  const state = new BrowserGuestStateStore();
  let disableGate = Promise.withResolvers();
  let rejectDisable = false;
  const cdpCalls = [];
  const guest = new FakeGuest();
  guest.url = 'https://signin.test/';
  guest.getUserAgent = () => 'Fixture/1.0';
  const replayed = [];
  guest.sendInputEvent = (ev) => replayed.push(ev);
  let attached = false;
  guest.debugger = Object.assign(new EventEmitter(), {
    isAttached: () => attached,
    attach: () => {
      attached = true;
    },
    detach: () => {
      attached = false;
      guest.debugger.emit('detach', {}, 'test detach');
    },
    sendCommand: (method, params) => {
      cdpCalls.push({ method, params });
      if (method === 'WebAuthn.disable') {
        if (rejectDisable) return Promise.reject(new Error('native disable failed'));
        return disableGate.promise;
      }
      return Promise.resolve({});
    },
  });
  const cdp = createBrowserGuestCdp({
    state,
    interceptFetchPatterns: () => [],
    matchInterceptRule: () => undefined,
  });
  const pageId = state.pageId(guest);
  const leases = createLeases(
    { notify() {}, handleNotification() {}, onClose() {} },
    { page: (id) => (id === pageId ? { guest, state: state.for(guest) } : undefined) },
    undefined,
    (id) => (id === pageId ? cdp.drive(guest) : undefined)
  );
  const nativeViews = createBrowserNativeViews({
    shell,
    currentGuest: () => guest,
    humanInput: (g, typing) => {
      leases.onUserInput(pageId, typing ? 'key' : 'pointer');
      return cdp.stopDriving(g);
    },
  });
  nativeViews.watch(guest);

  const leaseId = await leases.acquire(pageId, 'cmd-native', 30_000);
  await cdp.guestDebugger(guest);
  assert.equal(leases.leaseOn(pageId), leaseId);
  assert.equal(cdp.isWebAuthnSuppressed(guest), true);

  guest.emit('input-event', {}, { type: 'mouseDown', modifiers: ['leftbuttondown'] });
  assert.equal(leases.leaseOn(pageId), undefined, 'native PC takeover must drop the held agent lease');
  await waitUntil(() => cdpCalls.some((call) => call.method === 'WebAuthn.disable'));
  disableGate.resolve({});
  await waitUntil(() => !cdp.isWebAuthnSuppressed(guest));
  assert.deepEqual(replayed, [], 'the host never re-sends input the page already received');

  // A removal Chromium never acknowledged leaves either side possible: the
  // agent's next drive starts from a disable and ends acknowledged.
  const first = cdp.drive(guest);
  await cdp.waitForWebAuthn(guest);
  first();
  rejectDisable = true;
  guest.emit('input-event', {}, { type: 'rawKeyDown', keyCode: 'Enter', modifiers: [] });
  await waitUntil(() => cdpCalls.filter((call) => call.method === 'WebAuthn.disable').length === 2);
  await flush();
  rejectDisable = false;
  disableGate = Promise.withResolvers();
  disableGate.resolve({});
  cdpCalls.length = 0;
  const release = cdp.drive(guest);
  await cdp.waitForWebAuthn(guest);
  assert.deepEqual(
    cdpCalls
      .map((call) => call.method)
      .filter((method) => method.startsWith('WebAuthn.'))
      .slice(0, 2),
    ['WebAuthn.disable', 'WebAuthn.enable']
  );
  assert.equal(cdp.isWebAuthnSuppressed(guest), true);
  release();
  await cdp.detach(guest);
});
