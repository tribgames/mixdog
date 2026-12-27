import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { registerHooks } from 'node:module';
import test from 'node:test';

const windows = [];
let fault = '';
class WindowFixture extends EventEmitter {
  constructor(options) {
    super();
    windows.push(this);
    this.options = options;
    this.bounds = options;
    this.webContents = Object.assign(new EventEmitter(), {
      setWindowOpenHandler() {},
      executeJavaScript: async (script) => {
        if (this.isDestroyed()) {
          this.scriptsAfterClose = (this.scriptsAfterClose || 0) + 1;
          throw new Error('fixture script sent after close');
        }
        if (fault === 'script-hang')
          await new Promise((resolve) => {
            this.finishScript = resolve;
          });
        if (this.isDestroyed()) throw new Error('fixture renderer is closed');
        if (script.includes('window.mixdogAgentCursor(')) this.rendered = true;
        return { handler: true, ring: true, opacity: 1 };
      },
    });
  }
  getNativeWindowHandle() {
    const handle = Buffer.alloc(8);
    handle.writeBigUInt64LE(BigInt(windows.indexOf(this) + 1));
    return handle;
  }
  getMediaSourceId() {
    return `window:${windows.indexOf(this) + 1}:0`;
  }
  setTitle() {
    if (fault === 'setup') throw new Error('fixture setup failure');
  }
  setContentProtection() {}
  setVisibleOnAllWorkspaces() {}
  setAlwaysOnTop(value) {
    this.topmost = value;
  }
  setIgnoreMouseEvents(value) {
    this.clickThrough = value;
  }
  async loadURL() {
    if (fault === 'load-hang')
      await new Promise((resolve) => {
        this.finishLoading = resolve;
      });
  }
  isDestroyed() {
    return this.destroyed === true;
  }
  destroy() {
    if (this.isDestroyed()) return;
    this.destroyed = true;
    this.visible = false;
    this.emit('closed');
  }
  isVisible() {
    return this.visible === true;
  }
  showInactive() {
    this.visible = true;
  }
  hide() {
    this.visible = false;
  }
  setBounds(bounds) {
    this.bounds = bounds;
  }
  getBounds() {
    return this.bounds;
  }
  moveAbove(source) {
    if (source === 'window:57005:0') throw new Error('fixture target no longer exists');
    this.source = source;
  }
}
const realPointer = { x: 500, y: 500 };
const screen = Object.assign(new EventEmitter(), {
  screenToDipPoint: (point) => point,
  getCursorScreenPoint: () => ({ ...realPointer }),
  getAllDisplays: () => [{ bounds: { x: 0, y: 0, width: 1920, height: 1080 } }],
});
globalThis.cursorLifecycleElectron = { BrowserWindow: WindowFixture, screen };
registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url: 'data:text/javascript,export const {BrowserWindow,screen}=globalThis.cursorLifecycleElectron;',
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});
const { createComputerUseCursorOverlay } = await import('./cursor-overlay.ts');
const { prepareCursorFeedback } = await import('./cursor-readiness.ts');
const { filterComputerUseInternalWindows } = await import('./internal-windows.ts');
const { computerUseCoordinator: coordinator } = await import('../session/coordinator.ts');
const settle = () => new Promise((resolve) => setImmediate(resolve));
const begin = (sessionId, mode = 'background') => coordinator.beginCommand({ sessionId, action: 'click', mode });
const idOf = (window) => {
  const number = windows.indexOf(window) + 1;
  return process.platform === 'darwin'
    ? `cg:${number}`
    : `${process.platform === 'win32' ? 'hwnd' : 'x11'}:0x${number.toString(16)}`;
};
const show = (sessionId, windowId = 'hwnd:0xABC', mode = 'background') =>
  coordinator.showCursor({
    sessionId,
    windowId,
    mode,
    action: 'type',
    effect: 'type',
    x: 200,
    y: 100,
  });

test('repeated cursor lifetimes release native windows, internal ids and display listeners', async () => {
  fault = '';
  const start = windows.length;
  const events = ['display-metrics-changed', 'display-added', 'display-removed'];
  const listeners = events.map((event) => screen.listenerCount(event));
  const overlay = createComputerUseCursorOverlay();
  try {
    for (let index = 0; index < 200; index++) {
      const sessionId = `repeat-${index}`;
      begin(sessionId);
      assert.equal(await prepareCursorFeedback(sessionId), 'ready');
      show(sessionId);
      await settle();
      const window = windows[start + index];
      assert.equal(window.isVisible(), true);
      assert.equal(window.options.focusable, false);
      assert.equal(window.clickThrough, true);
      assert.equal(window.topmost, false);
      assert.equal(window.source, 'window:2748:0');
      coordinator.endExecution(sessionId);
      assert.equal(window.isDestroyed(), true);
      assert.deepEqual(filterComputerUseInternalWindows([{ id: idOf(window) }]), [{ id: idOf(window) }]);
    }
  } finally {
    overlay.dispose();
    coordinator.reset();
  }
  assert.deepEqual(
    events.map((event) => screen.listenerCount(event)),
    listeners
  );
  assert.equal(windows.slice(start).filter((window) => !window.isDestroyed()).length, 0);
  begin('after-dispose');
  show('after-dispose');
  await settle();
  assert.equal(windows.length, start + 200, 'a disposed subscriber cannot create another window');
  coordinator.reset();
});
