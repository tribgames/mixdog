import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createComputerPillSource } from './computer-pill.ts';
import { COMPUTER_USER_CONTROL, createComputerPillControls, createCoreUserControl } from './computer-user-control.ts';

const open = {
  active: true,
  observeOnly: false,
  controller: null,
  sessionThreadId: 'th1',
  sessions: [{ sessionThreadId: 'th1', observeOnly: false }],
};

test('the pill actions send computer/userControl and settle whatever the core answers', async () => {
  const sent = [];
  const control = createCoreUserControl(async (method, params) => {
    sent.push([method, params]);
    return { ok: sent.length === 1 };
  });
  await control.resume();
  await control.stop();
  assert.deepEqual(sent, [
    [COMPUTER_USER_CONTROL, { action: 'resume' }],
    [COMPUTER_USER_CONTROL, { action: 'stop' }],
  ]);
  const failing = createCoreUserControl(async () => {
    throw new Error('core unavailable');
  });
  await assert.rejects(failing.resume(), /core unavailable/);
});

function pillControls(section) {
  const source = createComputerPillSource(() => 5);
  if (section) source.apply(section);
  const sent = [];
  const host = [];
  const controls = createComputerPillControls({
    core: createCoreUserControl(async (_method, params) => {
      sent.push(params.action);
      return { ok: true };
    }),
    mirror: source,
    abortSession: async (id) => sent.push(`abort ${id}`),
    host: {
      pause: async () => host.push('pause'),
      resume: async (generation) => host.push(`resume ${generation}`),
      stop: async (ids) => host.push(`stop ${ids}`),
      configureIdleResume: (seconds) => host.push(`idle ${seconds}`),
    },
  });
  return { controls, sent, host };
}

test('while the core owns the computer the pill, the renderer-death pause and the shortcut go to the core', async () => {
  const { controls, sent, host } = pillControls(open);
  await controls.stop(['th1']);
  await controls.resume(3);
  await controls.pause();
  assert.deepEqual(sent, ['stop', 'abort th1', 'resume', 'pause']);
  assert.deepEqual(host, []);
});

test("the core's Stop failing still ends the turns, and the Stop reports the failure", async () => {
  const source = createComputerPillSource(() => 5);
  source.apply(open);
  const aborted = [];
  const controls = createComputerPillControls({
    core: createCoreUserControl(async () => {
      throw new Error('core gone');
    }),
    mirror: source,
    abortSession: async (id) => aborted.push(id),
    host: { pause: async () => {}, resume: async () => {}, stop: async () => {} },
  });
  await assert.rejects(controls.stop(['th1']), /core gone/);
  assert.deepEqual(aborted, ['th1']);
});

test("with no core session the desktop's own computer host keeps the pill actions", async () => {
  const { controls, sent, host } = pillControls(null);
  await controls.stop(['th1']);
  await controls.resume(3);
  await controls.pause();
  assert.deepEqual(sent, []);
  assert.deepEqual(host, ['stop th1', 'resume 3', 'pause']);
});
