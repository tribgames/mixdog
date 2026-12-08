import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { installViewportGuard } from './viewport-guard.ts';

function fakeWindow(initial = {}) {
  const win = new EventEmitter();
  const webContents = new EventEmitter();
  let visible = initial.visible ?? false;
  let minimized = initial.minimized ?? false;
  let destroyed = false;
  let innerSize = initial.innerSize ?? [800, 600];
  const contentBounds = initial.contentBounds ?? { x: 0, y: 0, width: 1200, height: 800 };
  let bounds = { ...contentBounds };
  const execCalls = [];
  const debuggerCommands = [];
  const boundsSet = [];
  let attached = false;

  webContents.executeJavaScript = async (code) => {
    execCalls.push(code);
    return innerSize;
  };
  webContents.getZoomFactor = () => 1;
  webContents.debugger = {
    isAttached: () => attached,
    attach: () => {
      attached = true;
    },
    detach: () => {
      attached = false;
    },
    sendCommand: async (command) => {
      debuggerCommands.push(command);
    },
  };

  win.webContents = webContents;
  win.isDestroyed = () => destroyed;
  win.isVisible = () => visible;
  win.isMinimized = () => minimized;
  win.getContentBounds = () => contentBounds;
  win.getBounds = () => ({ ...bounds });
  win.setBounds = (next) => {
    bounds = { ...next };
    boundsSet.push({ ...next });
  };

  return {
    win,
    execCalls,
    debuggerCommands,
    boundsSet,
    setVisible: (value) => {
      visible = value;
    },
    setMinimized: (value) => {
      minimized = value;
    },
    setInnerSize: (size) => {
      innerSize = size;
    },
    close: () => {
      destroyed = true;
      win.emit('closed');
    },
  };
}

const flushMicrotasks = async () => {
  for (let i = 0; i < 6; i += 1) await Promise.resolve();
};

test('viewport guard skips heartbeat while hidden or minimized and recovers when shown', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  const fake = fakeWindow({ visible: false, minimized: false });
  t.after(() => fake.close());

  installViewportGuard(fake.win);

  // Initial check and multiple 10s heartbeats while hidden execute no renderer JS.
  t.mock.timers.tick(35_000);
  await flushMicrotasks();
  assert.equal(fake.execCalls.length, 0, 'hidden window skips viewport probes');

  // Minimized window also skips heartbeat probes.
  fake.setVisible(true);
  fake.setMinimized(true);
  t.mock.timers.tick(25_000);
  await flushMicrotasks();
  assert.equal(fake.execCalls.length, 0, 'minimized window skips viewport probes');

  // Becoming visible triggers a check via `show`, clears the stuck CDP override, and nudges bounds.
  fake.setMinimized(false);
  fake.win.emit('show');
  t.mock.timers.tick(1_200);
  await flushMicrotasks();
  assert.equal(fake.execCalls.length, 1, 'initial mismatch probe runs after show');

  t.mock.timers.tick(400);
  await flushMicrotasks();
  assert.equal(fake.execCalls.length, 2, 'recheck probe confirms persistent mismatch');
  assert.deepEqual(fake.debuggerCommands, ['Emulation.clearDeviceMetricsOverride']);
  assert.equal(fake.boundsSet.length, 2, 'native 1px resize nudge runs');
  assert.equal(fake.boundsSet[0].width, 1199);
  assert.equal(fake.boundsSet[1].width, 1200);

  // Closing stops the heartbeat.
  fake.close();
  const countBefore = fake.execCalls.length;
  t.mock.timers.tick(30_000);
  await flushMicrotasks();
  assert.equal(fake.execCalls.length, countBefore, 'closed window runs no further probes');
});
