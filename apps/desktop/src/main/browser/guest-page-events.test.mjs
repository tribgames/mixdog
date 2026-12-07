import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { BrowserGuestStateStore } from './host-state.ts';
import { setPageFaultDiagnosticSink } from './page-fault-diagnostics.ts';
import { watchPageFaults } from './page-faults.ts';
import { handleWindowOpens } from './popup-opening.ts';

const fakeGuest = (url = 'https://example.test/') => {
  const guest = new EventEmitter();
  guest.id = Math.random();
  guest.getURL = () => url;
  guest.setWindowOpenHandler = (handler) => {
    guest.openHandler = handler;
  };
  return guest;
};

test('a failed main-frame load is a fault until the next main-frame navigation', () => {
  const state = new BrowserGuestStateStore();
  const guest = fakeGuest();
  watchPageFaults(state, guest);
  guest.emit('did-fail-load', {}, -3, 'ABORTED', 'https://example.test/', true);
  assert.equal(state.for(guest).fault, '');
  guest.emit('did-fail-load', {}, -105, 'NAME_NOT_RESOLVED', 'https://example.test/', false);
  assert.equal(state.for(guest).fault, '');
  guest.emit('did-fail-load', {}, -105, 'NAME_NOT_RESOLVED', 'https://example.test/', true);
  assert.match(state.for(guest).fault, /^page failed to load: NAME_NOT_RESOLVED \(-105\) /);
  // The error document finishing keeps the failure.
  guest.emit('did-finish-load');
  assert.match(state.for(guest).fault, /^page failed to load: /);
  guest.emit('did-start-navigation', { isMainFrame: true, isSameDocument: true });
  assert.match(state.for(guest).fault, /^page failed to load: /);
  guest.emit('did-start-navigation', { isMainFrame: true, isSameDocument: false });
  assert.equal(state.for(guest).fault, '');
  guest.emit('unresponsive');
  assert.equal(state.for(guest).fault, 'page became unresponsive');
  guest.emit('responsive');
  assert.equal(state.for(guest).fault, '');
});

test('unresponsive and failed-load faults reach the diagnostic sink with the host only', () => {
  const entries = [];
  setPageFaultDiagnosticSink((entry) => entries.push(entry));
  try {
    const state = new BrowserGuestStateStore();
    const guest = fakeGuest('https://example.test/private/path?token=secret');
    watchPageFaults(state, guest);
    guest.emit('unresponsive');
    guest.emit('did-fail-load', {}, -3, 'ABORTED', 'https://example.test/', true);
    guest.emit('did-fail-load', {}, -105, 'NAME_NOT_RESOLVED', 'https://example.test/', false);
    guest.emit('did-fail-load', {}, -105, 'NAME_NOT_RESOLVED', 'https://example.test/private?token=secret', true);
    assert.deepEqual(entries, [
      { source: 'unresponsive', scope: 'root', reason: 'page became unresponsive', host: 'example.test' },
      {
        source: 'did-fail-load',
        scope: 'root',
        reason: 'NAME_NOT_RESOLVED',
        errorCode: -105,
        host: 'example.test',
      },
    ]);
    assert.doesNotMatch(JSON.stringify(entries), /secret|private/);

    // One line per unresponsive episode, however often Electron repeats the event.
    entries.length = 0;
    guest.emit('responsive');
    guest.emit('unresponsive');
    guest.emit('unresponsive');
    guest.emit('unresponsive');
    assert.equal(entries.length, 1);
    assert.equal(state.for(guest).fault, 'page became unresponsive', 'the pane fault itself stays set');
    guest.emit('responsive');
    guest.emit('unresponsive');
    assert.equal(entries.length, 2, 'a new episode after responsive logs again');
    // A same-document navigation does not end it; a replaced document does.
    guest.emit('did-start-navigation', { isMainFrame: true, isSameDocument: true });
    guest.emit('unresponsive');
    assert.equal(entries.length, 2);
    guest.emit('did-start-navigation', { isMainFrame: true, isSameDocument: false });
    guest.emit('unresponsive');
    assert.equal(entries.length, 3);
  } finally {
    setPageFaultDiagnosticSink(undefined);
  }
});

test('a main-frame load after a crash clears the fault and the crash flag', () => {
  const state = new BrowserGuestStateStore();
  const guest = fakeGuest();
  watchPageFaults(state, guest);
  guest.emit('render-process-gone', {}, { reason: 'crashed', exitCode: 5 });
  assert.equal(state.for(guest).crashed, true);
  assert.equal(state.for(guest).fault, 'renderer crashed (exit 5)');
  // Not recovered yet: the next command still reloads it.
  guest.emit('did-start-navigation', { isMainFrame: true, isSameDocument: false });
  assert.equal(state.for(guest).crashed, true);
  guest.emit('did-finish-load');
  assert.equal(state.for(guest).fault, '');
  assert.equal(state.for(guest).crashed, false);
  assert.equal(state.takeCrashed(guest), false);
});

const openingHost = (state, overrides = {}) => {
  const adopted = [];
  return {
    adopted,
    host: {
      state,
      urlPolicy: {},
      admit: () => {},
      nativeView: () => false,
      popupWindowOptions: (native) => ({ native }),
      createPage: () => assert.fail('a non-native popup is created by Electron'),
      adoptWindow: (child) => child.window,
      adoptPopup: (opener, popup, select) => adopted.push({ opener, popup, select }),
      ...overrides,
    },
  };
};

test('window.open is allowed with popup options and the created window is adopted', () => {
  const state = new BrowserGuestStateStore();
  const guest = fakeGuest();
  const { host, adopted } = openingHost(state);
  handleWindowOpens(guest, host);
  const answer = guest.openHandler({ url: 'https://example.test/next', disposition: 'background-tab' });
  assert.deepEqual(answer, { action: 'allow', outlivesOpener: true, overrideBrowserWindowOptions: { native: false } });
  const child = { window: 'child-window', webContents: 'child-guest' };
  guest.emit('did-create-window', child, { url: 'https://example.test/next' });
  assert.deepEqual(adopted, [
    { opener: guest, popup: { window: 'child-window', guest: 'child-guest' }, select: false },
  ]);
});

test('window.open is denied and recorded once tab capacity is gone', () => {
  const state = new BrowserGuestStateStore();
  const guest = fakeGuest();
  const { host } = openingHost(state, {
    admit: () => {
      throw new Error('no capacity');
    },
  });
  handleWindowOpens(guest, host);
  assert.deepEqual(guest.openHandler({ url: 'about:blank', disposition: 'new-window' }), { action: 'deny' });
  assert.match(state.for(guest).networkFailures.at(-1), /^Blocked popup navigation: /);
});

test('native-view window.open adopts the popup synchronously before returning the guest to Electron', () => {
  const state = new BrowserGuestStateStore();
  const guest = fakeGuest();
  const created = { window: 'hosted-window', guest: 'hosted-guest' };
  const { host, adopted } = openingHost(state, {
    nativeView: () => true,
    createPage: (_options, hosted, webContents) => {
      assert.equal(hosted, true);
      assert.equal(webContents, 'electron-child');
      return created;
    },
  });
  handleWindowOpens(guest, host);
  const answer = guest.openHandler({ url: 'https://signin.test/popup', disposition: 'new-window' });
  assert.equal(answer.action, 'allow');
  const returned = answer.createWindow({ webContents: 'electron-child' });
  assert.equal(returned, 'hosted-guest');
  assert.deepEqual(
    adopted,
    [{ opener: guest, popup: created, select: false }],
    'adoptPopup must run synchronously before createWindow returns so suppression fences the first document'
  );
});
