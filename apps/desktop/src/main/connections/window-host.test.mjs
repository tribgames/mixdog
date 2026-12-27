import assert from 'node:assert/strict';
import { test } from 'node:test';
import { createWindowHost } from './window-host.ts';

function build(overrides = {}) {
  const calls = { open: [], close: [], focus: [], report: [] };
  let release;
  const deps = {
    open: (p) => {
      calls.open.push(p);
      return new Promise((resolve) => {
        release = resolve;
      });
    },
    close: (id) => calls.close.push(id),
    focus: (id, sessionId) => calls.focus.push([id, sessionId]),
    report: (method, params) => calls.report.push([method, params]),
    debounceMs: 10,
    ...overrides,
  };
  return { host: createWindowHost(deps), calls, release: (v) => release(v) };
}
const open = { connectionId: 'c1', kind: 'ssh', name: 'box' };

test('an open for a window still being created joins it: one creation, one answer', async () => {
  const { host, calls, release } = build();
  const first = host.handlers['host/window/open'](open);
  const second = host.handlers['host/window/open'](open);
  assert.equal(calls.open.length, 1);
  release(true);
  assert.deepEqual(await first, { opened: true });
  assert.deepEqual(await second, { opened: true });
  const third = host.handlers['host/window/open'](open);
  assert.equal(calls.open.length, 2);
  release(false);
  assert.deepEqual(await third, { opened: false });
});

test('a window that cannot be made answers opened false; bad params are invalid params', async () => {
  const { host } = build({
    open: async () => {
      throw new Error('boom');
    },
  });
  assert.deepEqual(await host.handlers['host/window/open'](open), { opened: false });
  await assert.rejects(host.handlers['host/window/open']({ connectionId: 'c', kind: 'x', name: 'n' }), {
    code: -32602,
  });
  await assert.rejects(host.handlers['host/window/close']({}), { code: -32602 });
});
