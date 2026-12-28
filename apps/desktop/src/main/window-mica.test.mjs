import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { setImmediate as nextTurn } from 'node:timers/promises';
import { test } from 'node:test';

import { createRequire } from 'node:module';
import { join } from 'node:path';

import { installMicaActiveAppearance, MICA_BUILD_FILE, nativeMica } from './window-mica.ts';

function fakeWindow(hwnd, { visible = true, minimized = false } = {}) {
  const window = new EventEmitter();
  const hooks = new Map();
  const state = { visible, minimized, destroyed: false };
  const handle = Buffer.alloc(8);
  handle.writeBigUInt64LE(hwnd);
  Object.assign(window, {
    getNativeWindowHandle: () => handle,
    hookWindowMessage: (message, callback) => hooks.set(message, callback),
    isDestroyed: () => state.destroyed,
    isMinimized: () => state.minimized,
    isVisible: () => state.visible,
  });
  return { window, hooks, state };
}

// The fallback when the native library is unavailable: the v1.4.5 hook and
// deferred repaint.
function fixture(options) {
  const { window, hooks, state } = fakeWindow(0x123456789n, options);
  const calls = [];
  installMicaActiveAppearance(window, {
    activate: (hwnd) => calls.push(hwnd),
    keepActive: () => false,
    release: () => assert.fail('nothing was installed'),
  });
  return { window, hooks, calls, state };
}

test('a window destroyed before its queued update never touches its stale HWND', async () => {
  const { calls, state } = fixture();
  state.destroyed = true;
  await nextTurn();
  assert.deepEqual(calls, []);
});

// Issue #325: a window procedure written in JavaScript forwards every message
// through a foreign call, so dragging the window by its title bar ran
// Chromium's move loop on that stack, and a garbage collection there aborted
// the app. The procedure that keeps the frame active is native: installing it
// registers no callback, yet a deactivation no longer reaches the frame. The
// probe windows are made through koffi (a test-only dependency until it is
// removed); the module under test uses none.
test('real Mica windows keep a native window procedure that answers deactivation as activation', {
  skip: process.platform !== 'win32',
}, async () => {
  const crate = join(import.meta.dirname, '..', '..', '..', '..', 'native', 'mixdog-window');
  // The crate's own linker setup (.cargo/config.toml) applies from its directory.
  execFileSync('cargo', ['build', '--locked', '--release'], {
    cwd: crate,
    env: { ...process.env, __CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT: '1' },
    stdio: 'ignore',
    windowsHide: true,
  });
  const library = join(process.env.CARGO_TARGET_DIR || join(crate, 'target'), 'release', MICA_BUILD_FILE);

  const koffi = createRequire(import.meta.url)('koffi');
  const user32 = koffi.load('user32.dll');
  const createWindow = user32.func(
    'uintptr_t __stdcall CreateWindowExW(uint32_t ex, str16 cls, str16 name, uint32_t style, int x, int y, int w, int h, uintptr_t parent, uintptr_t menu, uintptr_t inst, uintptr_t param)'
  );
  const sendMessage = user32.func(
    'intptr_t __stdcall SendMessageW(uintptr_t hwnd, uint32_t message, uintptr_t wParam, intptr_t lParam)'
  );
  const defWindowProc = user32.func(
    'intptr_t __stdcall DefWindowProcW(uintptr_t hwnd, uint32_t message, uintptr_t wParam, intptr_t lParam)'
  );
  const windowInfo = user32.func('bool __stdcall GetWindowInfo(uintptr_t hwnd, _Inout_ uint8_t *info)');
  const destroyWindow = user32.func('bool __stdcall DestroyWindow(uintptr_t hwnd)');
  const WS_ACTIVECAPTION = 1;
  // WINDOWINFO: cbSize, rcWindow, rcClient, dwStyle, dwExStyle, dwWindowStatus, ...
  const captionActive = (hwnd) => {
    const info = Buffer.alloc(60);
    info.writeUInt32LE(info.length, 0);
    assert.ok(windowInfo(hwnd, info));
    return info.readUInt32LE(44) === WS_ACTIVECAPTION;
  };
  const deactivate = (hwnd) => sendMessage(hwnd, 0x0086, 0, 0);
  const activate = (hwnd) => sendMessage(hwnd, 0x0086, 1, 0);

  const registered = [];
  const register = koffi.register;
  koffi.register = (...args) => {
    registered.push(args);
    return register.apply(koffi, args);
  };
  const reports = [];
  // Hidden STATIC windows: never shown, never activated. Two of them, since
  // every install goes through the same bindings.
  const handles = [0, 1].map(() => BigInt(createWindow(0, 'STATIC', '', 0, 0, 0, 0, 0, 0, 0, 0, 0)));
  assert.ok(handles.every((hwnd) => hwnd !== 0n));
  try {
    const native = nativeMica(library, (event, details) => reports.push({ event, ...details }));
    for (const hwnd of handles) {
      activate(hwnd);
      deactivate(hwnd);
      assert.equal(captionActive(hwnd), false, 'the probe sees a plain deactivation');
      const { window } = fakeWindow(hwnd);
      installMicaActiveAppearance(window, native);
      await nextTurn();
      assert.equal(captionActive(hwnd), true);
      deactivate(hwnd);
      assert.equal(captionActive(hwnd), true, 'the native procedure rewrote the deactivation');
      // Chromium deactivates the frame with a direct DefWindowProc call while
      // it handles WM_ACTIVATE; the procedure sets it active again afterwards.
      defWindowProc(hwnd, 0x0086, 0, 0);
      assert.equal(captionActive(hwnd), false);
      sendMessage(hwnd, 0x0006, 0, 0);
      assert.equal(captionActive(hwnd), true, 'the frame is active again after WM_ACTIVATE');
      window.emit('closed');
      deactivate(hwnd);
      assert.equal(captionActive(hwnd), false, 'closing removed the native procedure');
    }
    // Destroying a window with the procedure installed removes it natively.
    const { window } = fakeWindow(handles[0]);
    installMicaActiveAppearance(window, native);
    assert.ok(destroyWindow(handles[0]));
    handles[0] = 0n;
    window.emit('closed');
  } finally {
    koffi.register = register;
    for (const hwnd of handles) if (hwnd) destroyWindow(hwnd);
  }
  assert.deepEqual(registered, []);
  assert.deepEqual(reports, []);
});
