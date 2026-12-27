import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { test } from 'node:test';

// notification-window.ts reads Electron at import; outside Electron this stand-in answers (nothing here shows a toast).
registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? { url: 'data:text/javascript,export default "";export const BrowserWindow = {};', shortCircuit: true }
      : next(specifier, context);
  },
});
const { registerNotificationHost } = await import('./notification.ts');

function build(overrides = {}) {
  const handlers = new Map();
  const sent = [];
  const connection = {
    handleNotification: (method, handler) => handlers.set(method, handler),
    handleRequest: (method, handler) => handlers.set(method, handler),
    notify: (method, params) => sent.push([method, params]),
    onClose: () => {},
  };
  const calls = { toasts: [], activations: [], focused: [], steps: [], sounds: [] };
  const listeners = [];
  const closeAll = registerNotificationHost(connection, {
    createNotification: (content) => {
      const toast = {
        content,
        shown: 0,
        show() {
          this.shown += 1;
          if (overrides.showThrows) throw new Error('show failed');
        },
        close() {
          this.closed = (this.closed ?? 0) + 1;
        },
        on(event, fn) {
          listeners.push([toast, event, fn]);
        },
      };
      calls.toasts.push(toast);
      return toast;
    },
    playSound: async (volume) => {
      calls.sounds.push(volume);
      return 'played';
    },
    activate: (thread) => calls.activations.push(thread),
    isSupported: () => true,
    idleSeconds: () => 0,
    diagnostic: (event, details) => calls.steps.push([event, details]),
    ...overrides,
  });
  const show = (params) => handlers.get('host/notification/show')(params);
  const fire = (toast, event, ...args) => {
    for (const [t, e, fn] of listeners) if (t === toast && e === event) fn(...args);
  };
  const closeConnection = (connectionId) => handlers.get('host/notification/close')({ connectionId });
  return { show, calls, sent, fire, closeAll, closeConnection };
}

test('a click on a local toast brings the window forward on the session it names and reports the click to the core', () => {
  const { show, calls, sent, fire } = build();
  show({ title: 'T', body: 'B', threadId: 'th9' });
  fire(calls.toasts[0], 'click');
  assert.deepEqual(calls.activations, ['th9']);
  assert.deepEqual(sent, [['host/notification/clicked', { threadId: 'th9' }]]);
  assert.deepEqual(
    calls.steps.map(([event]) => event),
    ['turn-notification-requested', 'turn-notification-clicked']
  );
  assert.deepEqual(calls.steps[1][1], { sessionId: 'th9' });
});
