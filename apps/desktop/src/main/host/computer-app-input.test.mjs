import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';

registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url: 'data:text/javascript,export const screen = { screenToDipPoint: p => p, dipToScreenPoint: p => p, getDisplayMatching: () => ({ id: 7, scaleFactor: 1.5 }) }; export const BrowserWindow = { getAllWindows: () => globalThis.appWindows || [] };',
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});
const { registerComputerAppWindows, appWindowId } = await import('./computer-app-windows.ts');
const { registerComputerAppInput } = await import('./computer-app-input.ts');
const { createComputerSwitch, registerComputerScopes } = await import('./computer-scope.ts');
const { registerComputerUseInternalWindow } = await import('../computer/overlay/internal-windows.ts');

function fakeWindow(number, { editable = true, title = 'Mixdog', parent = null } = {}) {
  const sent = [];
  const inserted = [];
  let destroyed = false;
  const window = {
    sent,
    inserted,
    destroy: () => {
      destroyed = true;
    },
    isDestroyed: () => destroyed,
    getNativeWindowHandle: () => {
      const handle = Buffer.alloc(8);
      handle.writeBigUInt64LE(BigInt(number));
      return handle;
    },
    getMediaSourceId: () => `window:${number}:0`,
    getBounds: () => ({ x: 100, y: 50, width: 800, height: 600 }),
    getContentBounds: () => ({ x: 110, y: 80, width: 780, height: 560 }),
    getTitle: () => title,
    isFocused: () => true,
    getParentWindow: () => parent,
    webContents: {
      isDestroyed: () => destroyed,
      getZoomFactor: () => 1,
      getOSProcessId: () => 4242,
      insertText: async (text) => {
        inserted.push(text);
      },
      executeJavaScript: async () => editable,
      debugger: {
        isAttached: () => false,
        attach() {},
        detach() {},
        sendCommand: async (method, params) => {
          sent.push({ method, params });
        },
      },
    },
  };
  return window;
}

function rig(windows) {
  globalThis.appWindows = windows;
  const handlers = new Map();
  const cursors = [];
  const connection = { handleRequest: (method, run) => handlers.set(method, run), notify() {}, onClose() {} };
  registerComputerAppWindows(connection);
  const scopes = registerComputerScopes(connection, createComputerSwitch(true));
  registerComputerAppInput(connection, { showCursor: (...args) => cursors.push(args), scopes });
  const ask = (method, params, signal = new AbortController().signal) => handlers.get(method)(params, signal);
  return {
    cursors,
    ask: (params, signal) => ask('host/computer/appInput', params, signal),
    windows: () => ask('host/computer/appWindows', {}),
  };
}

const base = (window) => ({ sessionThreadId: 'thr_1', windowId: appWindowId(window) });
const rejects = (promise, code) => assert.rejects(promise, (error) => error.code === code);

test('a key reaches the renderer as key events, counted as presses, with the renderer pid', async () => {
  const window = fakeWindow(0x1ab);
  const { ask } = rig([window]);
  try {
    const answer = await ask({ ...base(window), op: 'key', keys: '^A' });
    assert.deepEqual(answer, { delivered: true, effect: 'delivered', presses: 1, pid: 4242 });
    assert.ok(window.sent.some((entry) => entry.params.type === 'rawKeyDown' && entry.params.modifiers === 2));
    assert.ok(window.sent.some((entry) => entry.params.type === 'keyUp'));
  } finally {
    delete globalThis.appWindows;
  }
});

test('a key the renderer has no mapping for is refused with background_unsupported and sends nothing', async () => {
  const window = fakeWindow(0x1ab);
  const { ask } = rig([window]);
  try {
    const answer = await ask({ ...base(window), op: 'key', keys: '{INSERT}' });
    assert.equal(answer.effect, 'refused');
    assert.equal(answer.code, 'background_unsupported');
    assert.equal(window.sent.length, 0);
  } finally {
    delete globalThis.appWindows;
  }
});

test('type at a point clicks it inside the renderer, inserts the text and reports the arrow', async () => {
  const window = fakeWindow(0x1ab);
  const { ask, cursors } = rig([window]);
  try {
    const answer = await ask({ ...base(window), op: 'type', text: 'héllo', x: 20, y: 30 });
    assert.deepEqual(window.inserted, ['héllo']);
    assert.deepEqual(
      window.sent.map((entry) => entry.params.type),
      ['mouseMoved', 'mousePressed', 'mouseReleased']
    );
    assert.deepEqual(window.sent[1].params, {
      x: 10,
      y: 0,
      button: 'left',
      clickCount: 1,
      modifiers: 0,
      type: 'mousePressed',
    });
    assert.deepEqual(answer, {
      delivered: true,
      effect: 'delivered',
      evidence: { editable: true },
      pid: 4242,
      cursor: { x: 120, y: 80 },
    });
    assert.deepEqual(cursors, [['thr_1', 120, 80, 'type']]);
  } finally {
    delete globalThis.appWindows;
  }
});

test('type into a window with no editable focus is not_editable and types nothing', async () => {
  const window = fakeWindow(0x1ab, { editable: false });
  const { ask } = rig([window]);
  try {
    const answer = await ask({ ...base(window), op: 'type', text: 'x' });
    assert.equal(answer.delivered, false);
    assert.equal(answer.effect, 'not_editable');
    assert.deepEqual(window.inserted, []);
  } finally {
    delete globalThis.appWindows;
  }
});

test('a preparatory click that fails is click_unconfirmed and nothing is typed', async () => {
  const window = fakeWindow(0x1ab);
  window.webContents.getZoomFactor = () => 0;
  const { ask } = rig([window]);
  try {
    const answer = await ask({ ...base(window), op: 'type', text: 'x', x: 5, y: 5 });
    assert.equal(answer.effect, 'click_unconfirmed');
    // A click that failed without saying whether it landed is treated as possibly landed (`preparatoryClickFailure`).
    assert.equal(answer.inputMayHaveExecuted, true);
    assert.match(answer.text, /zoom is unreadable/);
    assert.deepEqual(window.inserted, []);
  } finally {
    delete globalThis.appWindows;
  }
});

test('a window that is not app-owned, and malformed fields, are -32602', async () => {
  const window = fakeWindow(0x1ab);
  const { ask } = rig([window]);
  try {
    await rejects(ask({ sessionThreadId: 'thr_1', windowId: 'hwnd:0x999', op: 'key', keys: 'a' }), -32602);
    await rejects(ask({ ...base(window), op: 'sideways' }), -32602);
    await rejects(ask({ ...base(window), op: 'key' }), -32602);
    await rejects(ask({ ...base(window), op: 'click', x: 1 }), -32602);
    await rejects(ask({ ...base(window), op: 'click', x: 1, y: 1, clicks: 4 }), -32602);
    await rejects(ask({ ...base(window), op: 'wheel', dy: 'a' }), -32602);
    await rejects(ask('not an object'), -32602);
    assert.equal(window.sent.length, 0);
  } finally {
    delete globalThis.appWindows;
  }
});

test('an overlay window is not app-owned for input', async () => {
  const overlay = fakeWindow(0x3ef);
  const unregister = registerComputerUseInternalWindow(overlay);
  const { ask } = rig([overlay]);
  try {
    await rejects(ask({ ...base(overlay), op: 'key', keys: 'a' }), -32602);
  } finally {
    unregister();
    delete globalThis.appWindows;
  }
});

test('input queued in the window or half sent when its scope is revoked sends no further press, only the release', async () => {
  const window = fakeWindow(0x1ab);
  globalThis.appWindows = [window];
  const handlers = new Map();
  const connection = { handleRequest: (method, run) => handlers.set(method, run), notify() {}, onClose() {} };
  const scopes = registerComputerScopes(connection, createComputerSwitch(true));
  registerComputerAppInput(connection, { showCursor() {}, scopes });
  const ask = (params) => handlers.get('host/computer/appInput')(params, new AbortController().signal);
  // The first press is held in the debugger until the test lets it go: the barrier that orders the revocation.
  let pressed;
  const pressing = new Promise((resolve) => (pressed = resolve));
  let release;
  const released = new Promise((resolve) => (release = resolve));
  const send = window.webContents.debugger.sendCommand;
  window.webContents.debugger.sendCommand = async (method, params) => {
    await send(method, params);
    if (params.type === 'mousePressed' && params.clickCount === 1) {
      pressed();
      await released;
    }
  };
  try {
    const scoped = { ...base(window), automationScope: 5 };
    const first = ask({ ...scoped, op: 'click', x: 20, y: 30, clicks: 2 });
    await pressing;
    const queued = ask({ ...scoped, op: 'click', x: 40, y: 40 });
    await handlers.get('host/computer/revokeScopes')({ scopes: [5] });
    release();
    await assert.rejects(first);
    await assert.rejects(queued);
    const types = window.sent.map((entry) => entry.params.type);
    assert.equal(types.filter((type) => type === 'mousePressed').length, 1, `one press only: ${types}`);
    assert.equal(types.at(-1), 'mouseReleased', `the held button was let go: ${types}`);
  } finally {
    delete globalThis.appWindows;
  }
});

test('a window that closes between steps is window_gone, and an abort stops the input', async () => {
  const window = fakeWindow(0x1ab);
  const { ask } = rig([window]);
  try {
    window.webContents.debugger.sendCommand = async () => {
      window.destroy();
      throw new Error('Object has been destroyed');
    };
    assert.deepEqual(await ask({ ...base(window), op: 'key', keys: 'a' }), { delivered: false, effect: 'window_gone' });
    const live = fakeWindow(0x1ac);
    globalThis.appWindows = [live];
    const controller = new AbortController();
    controller.abort();
    await assert.rejects(ask({ ...base(live), op: 'key', keys: 'a' }, controller.signal));
    assert.equal(live.sent.length, 0);
  } finally {
    delete globalThis.appWindows;
  }
});
