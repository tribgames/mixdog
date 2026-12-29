import assert from 'node:assert/strict';
import test from 'node:test';

import { createBrowserEmulation } from './emulation.ts';

function recordingEmulation(answer = () => ({}), hooks = {}) {
  const calls = [];
  const emulation = createBrowserEmulation({
    cdp: {
      call: async (_guest, method, params, _signal, options) => {
        options?.beforeDispatch?.();
        calls.push({ method, params });
        return answer();
      },
    },
    invalidateInteractionState() {},
    ...hooks,
    snapshotResult: async () => ({ text: 'fixture snapshot' }),
  });
  return { calls, emulation, guest: { getUserAgent: () => 'Fixture/1.0' } };
}

const FIT = { width: 411, height: 782, deviceScaleFactor: 2.625 };

test('a phone fit changes only the device metrics and gives back exactly the ones before it', async () => {
  const { calls, emulation, guest } = recordingEmulation();
  // The agent's own emulation: a device size, a locale, a position and headers.
  await emulation.configureEmulation(guest, { width: 1280, height: 720, deviceScaleFactor: 1.5, mobile: true });
  await emulation.configureEmulation(guest, { locale: 'ko-KR' });
  await emulation.configureEmulation(guest, { latitude: 37.5, longitude: 127 });
  await emulation.configureEmulation(guest, { headers: { 'X-Agent': '1' } });
  const prior = calls.find((call) => call.method === 'Emulation.setDeviceMetricsOverride').params;

  calls.length = 0;
  await emulation.fitMetrics(guest, FIT, FIT);
  assert.deepEqual(
    calls.map((call) => call.method),
    ['Emulation.setDeviceMetricsOverride'],
    'no reset and no other domain is touched'
  );
  assert.deepEqual(
    [calls[0].params.width, calls[0].params.height, calls[0].params.deviceScaleFactor, calls[0].params.mobile],
    [411, 782, 2.625, true],
    'the guest keeps its mobile flag'
  );

  calls.length = 0;
  await emulation.unfitMetrics(guest);
  assert.deepEqual(
    calls,
    [{ method: 'Emulation.setDeviceMetricsOverride', params: prior }],
    'the exact metrics before'
  );

  // The agent's overrides are still in force: a later agent change to one of
  // their groups keeps its siblings, which only holds while nothing reset them.
  calls.length = 0;
  await emulation.configureEmulation(guest, { userAgent: 'Agent/3.0' });
  assert.deepEqual(calls.find((call) => call.method === 'Network.setUserAgentOverride').params, {
    userAgent: 'Agent/3.0',
    acceptLanguage: 'ko-KR',
  });
  assert.ok(!calls.some((call) => /clear/.test(call.method)));

  // No metrics before the fit: they are cleared again afterwards. A second
  // unfit changes nothing.
  const bare = recordingEmulation();
  await bare.emulation.fitMetrics(bare.guest, FIT, FIT);
  bare.calls.length = 0;
  await bare.emulation.unfitMetrics(bare.guest);
  await bare.emulation.unfitMetrics(bare.guest);
  assert.deepEqual(
    bare.calls.map((call) => call.method),
    ['Emulation.clearDeviceMetricsOverride']
  );

  // The page has not answered the fit yet: its metrics are given back all the same.
  const busy = recordingEmulation(() => new Promise(() => {}));
  void busy.emulation.fitMetrics(busy.guest, FIT, FIT);
  void busy.emulation.unfitMetrics(busy.guest);
  assert.deepEqual(
    busy.calls.map((call) => call.method),
    ['Emulation.setDeviceMetricsOverride', 'Emulation.clearDeviceMetricsOverride']
  );
});

test('a pane frames a zoomed fit at its CSS size, and an emulate command says what becomes of the fit', async () => {
  const log = [];
  const { emulation, guest } = recordingEmulation(() => void log.push('sent'), {
    onViewportChanged: (_guest, viewport) => log.push(viewport),
    onOwnMetrics: () => log.push('own'),
    onMetricsCleared: async () => void log.push('cleared'),
  });
  await emulation.fitMetrics(guest, { width: 1_079, height: 2_053, deviceScaleFactor: 1 }, FIT);
  assert.deepEqual(log.splice(0), ['sent', { width: 411, height: 782 }]);
  assert.equal(emulation.mobile(guest), false);

  await emulation.configureEmulation(guest, { width: 800, height: 600, mobile: true });
  assert.deepEqual(log.splice(0, 3), ['own', 'sent', { width: 800, height: 600 }], 'before the metrics are sent');
  assert.equal(emulation.mobile(guest), true);

  log.length = 0;
  await emulation.configureEmulation(guest, { reset: true });
  assert.deepEqual(
    log.filter((entry) => entry !== 'sent'),
    [null, 'cleared']
  );
  assert.equal(emulation.mobile(guest), false);
});
