import assert from 'node:assert/strict';
import { test } from 'node:test';

import { HOST_SCREEN_INDICATOR, HOST_SCREEN_INDICATOR_STOP, registerScreenIndicatorHost } from './screen-indicator.ts';

function rig() {
  const handlers = new Map();
  const notified = [];
  const closers = [];
  const shown = [];
  const connection = {
    handleRequest: (method, handler) => handlers.set(method, handler),
    notify: (method, params) => notified.push([method, params]),
    onClose: (listener) => closers.push(listener),
  };
  const closeAll = registerScreenIndicatorHost(connection, (options) => {
    const entry = { options, labels: [], closed: 0 };
    shown.push(entry);
    return { update: (label) => entry.labels.push(label), close: () => (entry.closed += 1) };
  });
  const call = (params) => handlers.get(HOST_SCREEN_INDICATOR)(params, new AbortController().signal);
  return { call, notified, closers, shown, closeAll };
}

test('the pill Stop is reported to the core once for the session it belongs to', async () => {
  const { call, shown, notified } = rig();
  await call({ state: 'show', screenId: '1', clientLabel: 'A' });
  await call({ state: 'show', screenId: '2', clientLabel: 'B' });
  shown[0].options.onStop();
  shown[1].options.onStop();
  assert.deepEqual(notified, [
    [HOST_SCREEN_INDICATOR_STOP, { screenId: '1' }],
    [HOST_SCREEN_INDICATOR_STOP, { screenId: '2' }],
  ]);
});
