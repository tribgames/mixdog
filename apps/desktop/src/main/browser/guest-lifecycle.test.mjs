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

const { createBrowserGuestLifecycle, offscreenWindowOptions } = await import('./guest-lifecycle.ts');
const { createBrowserGuestCdp } = await import('./cdp.ts');
const { createBrowserNativeViews } = await import('./native-view.ts');
const { createLeases } = await import('../host/browser-engine/lease.ts');
const { waitUntil } = await import('../../shared/core-src/runtime/shared/wait-until.test-support.mjs');

const { BrowserGuestStateStore } = await import('./guest-state.ts');
const { browserDocumentId } = await import('./host-state.ts');
const { BrowserSessionRegistry } = await import('./session-registry.ts');
const { DESKTOP_IPC } = await import('../../shared/contract.ts');

// Every top-level await ends before the first test is registered: the runner force-exits once the registered tests finish.
test('offscreen pages render at the primary display scale, not the Electron 42+ default of 1', () => {
  assert.deepEqual(offscreenWindowOptions().webPreferences.offscreen, { deviceScaleFactor: 1.5 });
  assert.equal(offscreenWindowOptions(true).webPreferences.offscreen, false);
});

test('only a page painted into the pane is kept from resizing its own window for fullscreen', () => {
  assert.equal(offscreenWindowOptions().webPreferences.disableHtmlFullscreenWindowResize, true);
  assert.equal(offscreenWindowOptions(true).webPreferences.disableHtmlFullscreenWindowResize, false);
});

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

test('a primary page is wired, in order, before its debugger comes up', async () => {
  const h = harness();
  // A webview attach is refused on the shell itself.
  assert.deepEqual(h.shellAttachEvents, ['will-attach-webview']);
  let prevented = false;
  h.shell.webContents.emit('will-attach-webview', { preventDefault: () => (prevented = true) });
  assert.equal(prevented, true);

  const guest = await h.lifecycle.ensureGuest('s1');
  assert.deepEqual(guest.loads, ['about:blank']);
  assert.deepEqual(h.guests, [guest]);
  assert.deepEqual(guest.listenerOrder, [
    'once:close',
    'once:destroyed',
    'did-navigate',
    'once:destroyed',
    'dom-ready',
    'dom-ready',
    'will-navigate',
    'will-redirect',
    'did-start-navigation',
    'did-redirect-navigation',
    'did-navigate',
    'did-create-window',
    'render-process-gone',
    'unresponsive',
    'responsive',
    'did-finish-load',
    'did-fail-load',
    'did-start-navigation',
  ]);
  assert.equal(typeof guest.openHandler, 'function');
  assert.deepEqual(h.cdpCalls, [['guestDebugger', guest.id]]);
  // Revealing is the default: the shell hears it.
  assert.deepEqual(log, [['send', DESKTOP_IPC.browserOpenRequested, { sessionId: 's1', reveal: true }]]);
  assert.deepEqual(h.surfaceRequests, [{ sessionId: 's1', reveal: true }]);
  assert.equal(await h.lifecycle.ensureGuest('s1', { reveal: false }), guest);
  assert.equal(h.surfaceRequests.length, 1);
});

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

test('a failed debugger start is a page diagnostic, never a host error', async () => {
  const h = harness({ cdpFailure: 'no target' });
  const guest = await h.lifecycle.ensureGuest('s1', { reveal: false });
  await flush();
  assert.match(h.state.for(guest).console.format('all', '', 10), /CDP initialization failed: no target/);
});

test('popups become numbered background pages of the opener session', async () => {
  const h = harness();
  const opener = await h.lifecycle.ensureGuest('s1', { reveal: false });
  const first = openPopup(opener, 'https://example.com/a');
  const entry = h.sessions.backgroundPages('s1').get('popup-1');
  assert.equal(entry.guest, first.webContents);
  assert.equal(entry.kind, 'popup');
  assert.equal(entry.opener, opener);
  assert.equal(entry.openerPageId, h.state.pageId(opener));
  assert.deepEqual(h.state.for(opener).openedPopups, ['popup-1']);
  assert.deepEqual(h.popups, [[opener.id, first.webContents.id, false]]);
  // A page window.open navigates gets its debugger without a blank first load.
  assert.deepEqual(h.cdpCalls.at(-1), ['attachOpenedPage', first.webContents.id]);
  assert.equal(h.sessions.currentGuest('s1'), opener);

  // A person's own gesture brings the popup forward as their selected tab.
  h.state.for(opener).actor = 'person';
  h.state.for(opener).personDialogAnswerAt = Date.now();
  const decision = opener.openHandler({ url: 'https://example.com/b', disposition: 'foreground-tab' });
  assert.equal(decision.action, 'allow');
  const second = openPopup(opener, 'https://example.com/b');
  assert.ok(h.sessions.backgroundPages('s1').has('popup-2'));
  assert.deepEqual(h.popups.at(-1), [opener.id, second.webContents.id, true]);
  assert.equal(h.sessions.currentGuest('s1'), second.webContents);

  // A closed popup leaves the registry with its window.
  first.destroy();
  assert.equal(h.sessions.backgroundPages('s1').has('popup-1'), false);
  assert.equal(
    h.lifecycle.backgroundEntryByPageId('s1', h.state.pageId(second.webContents).toUpperCase())[0],
    'popup-2'
  );
  assert.equal(h.lifecycle.backgroundEntryByPageId('s1', 'p999'), null);

  // Released sessions start their popup names over.
  h.lifecycle.releaseSession('s1');
  const again = await h.lifecycle.ensureGuest('s1', { reveal: false });
  openPopup(again, 'https://example.com/c');
  assert.deepEqual([...h.sessions.backgroundPages('s1').keys()], ['popup-1']);
});

test('surviving popups release closed visible and background openers while keeping openerPageId and live fallback', async () => {
  const h = harness();
  const visibleOpener = await h.lifecycle.ensureGuest('s1', { reveal: false });
  const visibleOpenerId = h.state.pageId(visibleOpener);
  const fromVisible = openPopup(visibleOpener, 'https://example.com/visible-popup');
  const fromVisibleEntry = h.sessions.backgroundPages('s1').get('popup-1');
  assert.equal(fromVisibleEntry.opener, visibleOpener);
  assert.equal(fromVisibleEntry.openerPageId, visibleOpenerId);

  // Closing a selected popup while its visible opener is live still returns to the opener.
  const shortLived = openPopup(visibleOpener, 'https://example.com/short');
  h.sessions.selectGuest('s1', shortLived.webContents);
  shortLived.destroy();
  assert.equal(h.sessions.currentGuest('s1'), visibleOpener);

  // Closing the visible opener while its popup survives releases the opener reference without losing openerPageId.
  visibleOpener.destroy();
  assert.equal(fromVisibleEntry.opener, undefined);
  assert.equal(fromVisibleEntry.openerPageId, visibleOpenerId);
  assert.equal(h.sessions.currentGuest('s1'), fromVisible.webContents);
  assert.deepEqual(h.surfaceRequests, [], 'a surviving popup keeps the panel open');

  // Background openers (including chained popups) release their reference when removed.
  const primary = await h.lifecycle.ensureGuest('s2', { reveal: false });
  const bg = h.lifecycle.ensureOffscreen('s2', 'research');
  const bgId = h.state.pageId(bg.guest);
  const fromBg = openPopup(bg.guest, 'https://example.com/bg-popup');
  const fromBgEntry = h.sessions.backgroundPages('s2').get('popup-1');
  const fromBgId = h.state.pageId(fromBg.webContents);
  const chained = openPopup(fromBg.webContents, 'https://example.com/chained-popup');
  const chainedEntry = h.sessions.backgroundPages('s2').get('popup-2');
  assert.equal(fromBgEntry.opener, bg.guest);
  assert.equal(fromBgEntry.openerPageId, bgId);
  assert.equal(chainedEntry.opener, fromBg.webContents);
  assert.equal(chainedEntry.openerPageId, fromBgId);

  bg.window.destroy();
  assert.equal(fromBgEntry.opener, undefined);
  assert.equal(fromBgEntry.openerPageId, bgId);
  assert.equal(chainedEntry.opener, fromBg.webContents);

  fromBg.destroy();
  assert.equal(chainedEntry.opener, undefined);
  assert.equal(chainedEntry.openerPageId, fromBgId);

  // Closing the selected orphan popup falls back to the remaining live page, never its removed opener.
  h.sessions.selectGuest('s2', chained.webContents);
  chained.destroy();
  assert.equal(h.sessions.currentGuest('s2'), primary);

  // An opener whose guest is destroyed before its window reports closing is also released on read,
  // and a popup adopted from an already-unregistered opener never retains it.
  const delayed = h.lifecycle.ensureOffscreen('s2', 'delayed');
  const delayedId = h.state.pageId(delayed.guest);
  openPopup(delayed.guest, 'https://example.com/delayed-popup');
  const delayedEntry = h.sessions.backgroundPages('s2').get('popup-3');
  assert.equal(delayedEntry.opener, delayed.guest);
  delayed.guest.destroy();
  assert.equal(delayedEntry.opener, undefined);
  assert.equal(delayedEntry.openerPageId, delayedId);

  const gone = h.lifecycle.ensureOffscreen('s2', 'gone');
  const goneId = h.state.pageId(gone.guest);
  h.sessions.deleteBackgroundPage('s2', 'gone', gone);
  openPopup(gone.guest, 'https://example.com/already-gone');
  const gonePopupEntry = h.sessions.backgroundPages('browser').get('popup-1');
  assert.equal(gonePopupEntry.opener, undefined);
  assert.equal(gonePopupEntry.openerPageId, goneId);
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

test('a page joining, changing kind in, or leaving the background pages changes its facts', () => {
  const h = harness();
  const changes = [];
  h.state.onChange((guest, event) => {
    if (event.kind === 'changed') changes.push([guest.id, event.reason]);
  });
  const page = h.lifecycle.ensureOffscreen('s1', 'research');
  assert.deepEqual(changes, [[page.guest.id, 'background']]);
  page.kind = 'user';
  assert.deepEqual(changes.at(-1), [page.guest.id, 'background']);
  assert.equal(page.kind, 'user');
  const count = changes.length;
  page.kind = 'user';
  assert.equal(changes.length, count, 'the same kind is no change');
  h.lifecycle.destroyBackgroundPage('s1', 'research', page);
  assert.deepEqual(changes.at(-1), [page.guest.id, 'background']);
});

test('ensureOffscreen reuses a live named page and replaces a closed one', () => {
  const h = harness();
  const page = h.lifecycle.ensureOffscreen('s1', 'research');
  assert.equal(page.kind, 'agent');
  assert.equal(h.sessions.backgroundPages('s1').get('research'), page);
  assert.deepEqual(h.cdpCalls, [['guestDebugger', page.guest.id]]);
  page.lastUsedAt = 0;
  assert.equal(h.lifecycle.ensureOffscreen('s1', 'research'), page);
  assert.ok(page.lastUsedAt > 0);
  page.window.destroy();
  const replaced = h.lifecycle.ensureOffscreen('s1', 'research');
  assert.notEqual(replaced, page);
  assert.equal(h.sessions.backgroundPages('s1').get('research'), replaced);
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

test('a closed tab opens again under its id, but for one another session has, and no later page gets it', async () => {
  const h = harness();
  const other = await h.lifecycle.ensureGuest('s2', { reveal: false });
  const taken = h.state.pageId(other);
  assert.notEqual(h.state.pageId(await h.lifecycle.reopenPage('s1', taken)), taken);
  h.lifecycle.releaseSession('s1');
  // An id from before this browser was built, further on than it has counted.
  const page = await h.lifecycle.reopenPage('s1', 'p7');
  assert.equal(h.state.pageId(page), 'p7');
  assert.equal(await h.lifecycle.reopenPage('s1', 'p7'), page);
  assert.equal(h.state.pageId(h.lifecycle.ensureOffscreen('s2', 'next').guest), 'p8');
});

test('deleting a session forgets what it would restore', async () => {
  const h = harness();
  const primary = await h.lifecycle.ensureGuest('s1', { reveal: false });
  primary.url = 'https://example.com/primary';
  h.lifecycle.claimPage('s1', primary); // navigating a page makes it the user's, not a stand-in
  h.lifecycle.releaseSession('s1', true);
  h.lifecycle.releaseSession('s1');
  await h.lifecycle.restoreSession('s1');
  assert.equal(h.sessions.liveGuest('s1'), null);
});

test('a restore overtaken by a release fails without tearing anything else down', async () => {
  const h = harness();
  const primary = await h.lifecycle.ensureGuest('s1', { reveal: false });
  primary.url = 'https://example.com/primary';
  h.lifecycle.claimPage('s1', primary); // navigating a page makes it the user's, not a stand-in
  h.lifecycle.releaseSession('s1', true);
  const restoring = h.lifecycle.restoreSession('s1');
  h.lifecycle.releaseSession('s1');
  await assert.rejects(restoring, { message: 'Browser page changed during restore.' });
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

test('an unload during a restore does not let the retry reissue a document id', async () => {
  const h = harness();
  const primary = await h.lifecycle.ensureGuest('s1', { reveal: false });
  primary.url = 'https://example.com/primary';
  h.lifecycle.claimPage('s1', primary);
  h.lifecycle.ensureOffscreen('s1', 'research').guest.url = 'https://example.com/research';
  h.lifecycle.releaseSession('s1', true);
  const originalLoad = FakeGuest.prototype.loadURL;
  let release;
  let held = false;
  FakeGuest.prototype.loadURL = function (url) {
    if (!held && url === 'about:blank' && h.sessions.backgroundPageForGuest('s1', this)) {
      held = true;
      return new Promise((resolve) => (release = resolve));
    }
    return originalLoad.call(this, url);
  };
  try {
    const restoring = h.lifecycle.restoreSession('s1');
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(held, true);
    const used = browserDocumentId(h.state, h.sessions.visibleGuests('s1')[0]);
    // The unload closes the partial pages before the restore can record anything.
    h.lifecycle.releaseSession('s1', true);
    release();
    await assert.rejects(restoring);
    FakeGuest.prototype.loadURL = originalLoad;
    await h.lifecycle.restoreSession('s1');
    const retried = browserDocumentId(h.state, h.sessions.visibleGuests('s1')[0]);
    assert.equal(retried.split(':')[0], used.split(':')[0]);
    assert.notEqual(retried, used);
  } finally {
    FakeGuest.prototype.loadURL = originalLoad;
  }
});
test('surface requests need a live shell window; a failed open is reported quietly', async () => {
  const h = harness();
  h.lifecycle.requestBrowserSurface('s1', 'hide');
  h.lifecycle.requestBrowserSurface('s1', 'handoff');
  assert.deepEqual(h.surfaceRequests, [
    { sessionId: 's1', hide: true },
    { sessionId: 's1', reveal: true, handoff: true },
  ]);
  h.lifecycle.reportOpenFailure('s1', 'refused', 'p9');
  assert.deepEqual(h.surfaceRequests.at(-1), { sessionId: 's1', reveal: true, tabId: 'p9', error: 'refused' });
  h.shell.destroy();
  assert.throws(() => h.lifecycle.requestBrowserSurface('s1', true), { message: 'desktop window is unavailable' });
  h.lifecycle.reportOpenFailure('s1', 'refused');
  assert.equal(h.surfaceRequests.length, 3);
});

test('revealPage selects the page and reports whether a panel showed it', async () => {
  const shown = [];
  const h = harness({
    waitUntilShown: (guest, timeoutMs) => {
      shown.push([guest.id, timeoutMs]);
      return Promise.resolve(true);
    },
  });
  await h.lifecycle.ensureGuest('s1', { reveal: false });
  const page = h.lifecycle.ensureOffscreen('s1', 'research');
  assert.equal(await h.lifecycle.revealPage('s1', page.guest), 'shown');
  assert.deepEqual(shown, [[page.guest.id, 3_000]]);
  assert.equal(h.sessions.currentGuest('s1'), page.guest);
  assert.deepEqual(h.surfaceRequests.at(-1), {
    sessionId: 's1',
    reveal: true,
    tabId: h.state.pageId(page.guest),
    title: page.guest.getTitle(),
  });
  const plain = harness();
  const guest = await plain.lifecycle.ensureGuest('s1', { reveal: false });
  assert.equal(await plain.lifecycle.revealPage('s1', guest), 'pending');
});

test('discardCreatedPage closes only pages that never held a document', async () => {
  const h = harness();
  const primary = await h.lifecycle.ensureGuest('s1', { reveal: false });
  const page = h.lifecycle.ensureOffscreen('s1', 'research');
  page.guest.url = 'https://example.com/';
  assert.equal(h.lifecycle.discardCreatedPage('s1', page.guest), false);
  page.guest.url = '';
  assert.equal(h.lifecycle.discardCreatedPage('s1', page.guest), true);
  assert.equal(page.window.isDestroyed(), true);
  assert.equal(h.sessions.backgroundPages('s1').size, 0);
  assert.equal(h.lifecycle.discardCreatedPage('s1', page.guest), false);
  assert.equal(h.lifecycle.discardCreatedPage('s2', primary), false);
  assert.equal(h.lifecycle.discardCreatedPage('s1', primary), true);
  assert.equal(primary.isDestroyed(), true);
  assert.deepEqual(h.sessions.visibleGuests('s1'), []);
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

test('losing the last page folds its panel', async () => {
  const h = harness();
  const page = h.lifecycle.ensureOffscreen('s1', 'research');
  page.window.destroy();
  assert.deepEqual(h.surfaceRequests, [{ sessionId: 's1', hide: true }]);
  h.lifecycle.destroyBackgroundPage('s1', 'research', page);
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

test('a native press held still keeps its page until the release, or a move with no button down', () => {
  const shell = Object.assign(new FakeWindow(), {
    contentView: { children: [], addChildView() {}, removeChildView() {} },
    isVisible: () => true,
    isMinimized: () => false,
  });
  const guest = new FakeGuest();
  const reports = [];
  const nativeViews = createBrowserNativeViews({
    shell,
    currentGuest: () => guest,
    humanInput: (_guest, typing, pointer) => {
      reports.push([typing, pointer]);
    },
  });
  nativeViews.watch(guest);
  const input = (type, modifiers = []) => guest.emit('input-event', {}, { type, modifiers });
  input('mouseDown', ['leftbuttondown']);
  input('mouseMove', ['leftbuttondown']);
  input('mouseUp');
  input('mouseMove');
  input('touchStart');
  // The release happened outside the page: the next move without a button ends the press.
  input('mouseMove');
  assert.deepEqual(reports, [
    [false, true],
    // A drag that moves, then pauses, is still a press.
    [false, true],
    [false, false],
    [false, true],
    [false, false],
  ]);
});
