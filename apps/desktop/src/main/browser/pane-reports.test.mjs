import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { DESKTOP_IPC } from '../../shared/contract.ts';
import { registerBrowserIpc } from '../ipc-browser.ts';
import { browserPaneReports } from './pane-reports.ts';

const settled = () => new Promise((resolve) => setImmediate(resolve));

function pane() {
  const state = { gone: false, started: true };
  const told = [];
  const host = {
    releaseSession: (...args) => told.push(['release', ...args]),
    setGuestActive: (...args) => told.push(['active', ...args]),
    browserPanelShown: (id, shown) => told.push(['shown', id, shown]),
  };
  const browserHost = browserPaneReports({
    gone: () => state.gone,
    neverStarted: () => !state.started,
    ready: async () => {
      if (state.gone) throw new Error('The in-app browser is not open.');
      return host;
    },
  });
  const handlers = new Map();
  registerBrowserIpc({ handle: (channel, fn) => handlers.set(channel, fn), browserHost });
  const sender = Object.assign(new EventEmitter(), { id: 1 });
  return { state, told, sender, call: (channel, ...args) => handlers.get(channel)({ sender }, ...args) };
}

test('a window that hides and goes after its browser went asks nothing of it', async (t) => {
  const failures = [];
  const failed = (error) => failures.push(error.message);
  const others = process.listeners('unhandledRejection');
  process.removeAllListeners('unhandledRejection');
  process.on('unhandledRejection', failed);
  t.after(() => {
    process.off('unhandledRejection', failed);
    for (const listener of others) process.on('unhandledRejection', listener);
  });
  const { state, told, sender, call } = pane();
  await call(DESKTOP_IPC.browserSetActiveGuest, 's1', 7, true, true, 'left');
  await call(DESKTOP_IPC.browserSetActiveGuest, 's1', 7, true, true, 'right');
  await settled();
  assert.equal(told.length, 2);
  state.gone = true;
  // One pane's end is told while the other still counts, so the report says "shown" as well as "hidden".
  await call(DESKTOP_IPC.browserSetActiveGuest, 's1', 7, false, false, 'left');
  await call(DESKTOP_IPC.browserPanelShown, 's1', false, 'left');
  await call(DESKTOP_IPC.browserReleasePage, 'main-browser-a');
  sender.emit('destroyed');
  await settled();
  assert.deepEqual(failures, []);
  assert.equal(told.length, 2);
});

test('only a report of something shown starts a browser that never ran', async () => {
  const { state, told, call } = pane();
  state.started = false;
  await call(DESKTOP_IPC.browserSetActiveGuest, 's1', 7, false);
  await call(DESKTOP_IPC.browserPanelShown, 's1', false, 'left');
  await call(DESKTOP_IPC.browserReleasePage, 'main-browser-a');
  await settled();
  assert.deepEqual(told, []);
  await call(DESKTOP_IPC.browserPanelShown, 's1', true, 'left');
  await settled();
  assert.deepEqual(told, [['shown', 's1', true]]);
});
