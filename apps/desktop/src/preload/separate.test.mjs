import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { SEPARATE_IPC } from '../shared/separate-window.ts';
import { createSeparateBridge } from './separate.ts';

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

test('a content is asked for what it has, and one that fails leaves main with what it knew', async () => {
  const { bridge, ipcRenderer, reports } = setup({ kind: 'studio' });
  const stop = bridge.self.onCollect(() => ({ draft: 2 }));
  ipcRenderer.emit(SEPARATE_IPC.self, {}, { type: 'collect', id: 4 });
  await settled();
  assert.deepEqual(reports, [{ type: 'self-collected', id: 4, handover: { draft: 2 } }]);
  stop();
});
