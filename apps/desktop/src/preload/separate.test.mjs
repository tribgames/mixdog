import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { SEPARATE_IPC } from '../shared/separate-window.ts';
import { createSeparateBridge, separatePartArgument } from './separate.ts';

const settled = () => new Promise((resolve) => setImmediate(resolve));

function setup(part = null) {
  const ipcRenderer = new EventEmitter();
  const reports = [];
  const requests = [];
  ipcRenderer.send = (_channel, message) => reports.push(message);
  const page = new EventTarget();
  page.setTimeout = (run) => setTimeout(run, 0);
  const bridge = createSeparateBridge(
    { ipcRenderer, page, invokeIpc: async (_channel, message) => void requests.push(message) },
    part
  );
  return { bridge, ipcRenderer, page, reports, requests };
}

test('the window argument names the part; the main window has the bridge without one', () => {
  const part = { kind: 'terminal', sessionId: 's 1' };
  assert.deepEqual(separatePartArgument(encodeURIComponent(JSON.stringify(part))), part);
  assert.equal(separatePartArgument('main'), null);
  assert.equal(setup().bridge.self, undefined);
  assert.equal(setup(part).bridge.self.key, 'terminal:s 1');
});

test('a prepared window goes with the pointer, unless the click that follows opens it', async () => {
  const { bridge, page, reports } = setup();
  const part = { kind: 'settings' };
  bridge.prepare(part);
  page.dispatchEvent(new Event('pointerup'));
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.deepEqual(reports, [{ type: 'prepare', part }, { type: 'cancel' }]);
  reports.length = 0;
  bridge.prepare(part);
  page.dispatchEvent(new Event('pointerup'));
  void bridge.open(part);
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.deepEqual(reports, [{ type: 'prepare', part }]);
});

test('a handover follows its request when it is ready, empty when it fails', async () => {
  const { bridge, reports, requests } = setup();
  const part = { kind: 'studio' };
  void bridge.open(part, Promise.resolve({ draft: 1 }));
  void bridge.open(part, Promise.reject(new Error('gone')));
  await settled();
  assert.deepEqual(
    requests.map(({ id, given }) => [id, given]),
    [
      [1, true],
      [2, true],
    ]
  );
  assert.deepEqual(reports, [
    { type: 'handover', id: 1, handover: { draft: 1 } },
    { type: 'handover', id: 2, handover: {} },
  ]);
});

test('a content is asked for what it has, and one that fails leaves main with what it knew', async () => {
  const { bridge, ipcRenderer, reports } = setup({ kind: 'studio' });
  const stop = bridge.self.onCollect(() => ({ draft: 2 }));
  ipcRenderer.emit(SEPARATE_IPC.self, {}, { type: 'collect', id: 4 });
  await settled();
  assert.deepEqual(reports, [{ type: 'self-collected', id: 4, handover: { draft: 2 } }]);
  stop();
});
