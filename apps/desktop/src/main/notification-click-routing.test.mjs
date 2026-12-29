import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { registerHooks } from 'node:module';
import test from 'node:test';
import { createPrimaryWindowActivation, openDesktopNotificationSession } from './notification-window.ts';
import { DESKTOP_IPC } from '../shared/contract-ipc.ts';

// The host's toast presenter reads Electron's types at import; outside Electron this stand-in answers.
registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? { url: 'data:text/javascript,export default "";export const BrowserWindow = {};', shortCircuit: true }
      : next(specifier, context);
  },
});
const { registerNotificationHost } = await import('./host/notification.ts');

/** A window that records what reaches it; `mode` is how the user left it. */
function fakeWindow(mode = 'visible') {
  const state = { mode, calls: [] };
  const window = {
    isDestroyed: () => false,
    isMinimized: () => state.mode === 'minimized',
    isVisible: () => state.mode !== 'hidden',
    restore: () => state.calls.push('restore'),
    show: () => state.calls.push('show'),
    focus: () => state.calls.push('focus'),
    webContents: { isDestroyed: () => false, send: (...args) => state.calls.push(args) },
  };
  return { window, state };
}

const sent = (state) => state.calls.filter(Array.isArray);

/** The real host presenter and the real click route; only Electron is faked. The core's `host/notification/show` is what a toast is. */
function harness({ windows }) {
  const notifications = [];
  let recreated = 0;
  let current = windows.initial;
  const activation = createPrimaryWindowActivation(
    () => current,
    () => {
      recreated++;
    }
  );
  const handlers = new Map();
  registerNotificationHost(
    {
      handleNotification: (method, handler) => handlers.set(method, handler),
      handleRequest: (method, handler) => handlers.set(method, handler),
      notify: () => {},
      onClose() {},
    },
    {
      createNotification: (content) => {
        const notification = new EventEmitter();
        Object.assign(notification, { content, show() {}, close() {} });
        notifications.push(notification);
        return notification;
      },
      activate: (sessionId) => activation.activate(sessionId),
      isSupported: () => true,
      idleSeconds: () => 0,
    }
  );
  /** The core tells a toast for each of `rows`. */
  const finish = (rows) => {
    for (const row of rows)
      handlers.get('host/notification/show')({ title: 'T', body: 'finished the work', threadId: row.id });
  };
  return {
    notifications,
    activation,
    finish,
    setWindow: (next) => {
      current = next;
    },
    recreated: () => recreated,
  };
}

for (const mode of ['hidden', 'minimized', 'visible']) {
  test(`a notification click restores/focuses the ${mode} window before sending the exact session`, () => {
    const { window, state } = fakeWindow(mode);
    assert.equal(openDesktopNotificationSession(window, 'exact-background-session'), true);
    assert.deepEqual(state.calls, [
      ...(mode === 'minimized' ? ['restore'] : []),
      ...(mode === 'hidden' ? ['show'] : []),
      'focus',
      [DESKTOP_IPC.notificationOpenSession, 'exact-background-session'],
    ]);
  });
}

test('a click with no window rebuilds it and delivers the session once it exists', async () => {
  const h = harness({ windows: { initial: null } });
  h.finish([{ id: 'room-1', agentRoom: { name: 'Planning' } }]);
  h.notifications[0].emit('click');
  assert.equal(h.recreated(), 1, 'the window is asked for again');
  const { window, state } = fakeWindow('hidden');
  h.setWindow(window);
  h.activation.flush();
  assert.deepEqual(sent(state), [[DESKTOP_IPC.notificationOpenSession, 'room-1']]);
  h.activation.flush();
  assert.equal(sent(state).length, 1, 'delivered exactly once');
});

test('a window closed to the tray while minimized is told it shows, or its page draws nothing', () => {
  // As Electron on Windows: `restore` alone brings the window up, its page not told.
  const state = { visible: false, minimized: true, pageShown: false };
  const window = {
    isDestroyed: () => false,
    isMinimized: () => state.minimized,
    isVisible: () => state.visible,
    restore: () => Object.assign(state, { visible: true, minimized: false }),
    show: () => Object.assign(state, { pageShown: true }, state.visible ? {} : { visible: true }),
    focus: () => {},
  };
  createPrimaryWindowActivation(() => window).activate();
  assert.deepEqual(state, { visible: true, minimized: false, pageShown: true });
});
