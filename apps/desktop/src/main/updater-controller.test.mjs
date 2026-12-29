import assert from 'node:assert/strict';
import { test } from 'node:test';

import { flushEditorBackups } from './editor-backup-flush.ts';
import { backupWindow } from './test-support/editor-backup-window.mjs';
import { createUpdaterController, startRounds, startUnattendedInstall } from './updater-controller.ts';
import { normalizeUpdaterDevFeed } from './updater-feed.ts';

/** The local core as the controller sees it; each answer defaults to an idle core. */
const coreOf = ({
  running = async () => 0,
  hold = async () => 0,
  release = async () => {},
  stop = async () => {},
} = {}) => ({ running, hold, release, stop });

function setup({
  currentVersion = '1.0.0',
  enabled = true,
  ready: initialReady,
  latestVersion = '2.0.0',
  busy,
  automaticAllowed,
} = {}) {
  const calls = [];
  const scheduledInstalls = [];
  let ready = initialReady;
  let offeredVersion = latestVersion;
  const service = {
    async checkForUpdates() {
      calls.push('check');
      return { isUpdateAvailable: true, updateInfo: { version: offeredVersion } };
    },
    async downloadUpdate() {
      calls.push('download');
    },
    quitAndInstall() {
      calls.push('install');
    },
  };
  return {
    calls,
    controller: createUpdaterController({
      enabled,
      currentVersion,
      automaticAllowed,
      service,
      persistence: {
        get: () => ready,
        set: (value) => {
          ready = value;
        },
        clear: () => {
          ready = undefined;
        },
      },
      stop: async () => {
        calls.push('stop');
      },
      core: busy ? coreOf({ running: busy }) : undefined,
      scheduleInstall: (install) => {
        calls.push('schedule-install');
        scheduledInstalls.push(install);
      },
    }),
    getReady: () => ready,
    setLatestVersion: (version) => {
      offeredVersion = version;
    },
    launchScheduledInstall: () => {
      assert.equal(scheduledInstalls.length, 1);
      scheduledInstalls.shift()();
    },
  };
}

test('updater checks, downloads, persists, and exposes the ready update', async () => {
  const updater = setup();
  const states = [];
  updater.controller.subscribe((state) => states.push(state.status));

  await updater.controller.start();

  assert.deepEqual(updater.calls, ['check', 'download']);
  assert.deepEqual(updater.getReady(), { version: '2.0.0' });
  assert.deepEqual(states, ['idle', 'checking', 'downloading', 'ready']);
  assert.deepEqual(updater.controller.getState(), { status: 'ready', version: '2.0.0' });
});

test('updater revalidates a persisted target through the updater cache on launch', async () => {
  const updater = setup({ ready: { version: '2.0.0' } });

  await updater.controller.start();

  assert.deepEqual(updater.calls, ['check', 'download']);
  assert.deepEqual(updater.controller.getState(), { status: 'ready', version: '2.0.0' });
});

test('updater acknowledges install before launching the downloaded update', async () => {
  const updater = setup();

  await Promise.all([updater.controller.check(), updater.controller.check(), updater.controller.check()]);
  await updater.controller.install();

  assert.deepEqual(updater.calls, ['check', 'download', 'stop', 'schedule-install']);
  assert.deepEqual(updater.controller.getState(), { status: 'installing', version: '2.0.0' });

  updater.launchScheduledInstall();
  assert.deepEqual(updater.calls, ['check', 'download', 'stop', 'schedule-install', 'install']);
  assert.deepEqual(updater.controller.getState(), { status: 'installing', version: '2.0.0' });
});

test('the statistics are looked at every round, and an update only while that is allowed', async (t) => {
  t.mock.timers.enable({ apis: ['setInterval'] });
  for (const allowed of [false, true]) {
    const updater = setup({ automaticAllowed: async () => allowed, latestVersion: '1.0.0' });
    let looks = 0;
    const rounds = startRounds(updater.controller, { everyMs: 1000, look: () => looks++ });
    await rounds.started;
    for (let round = 0; round < 2; round++) {
      t.mock.timers.tick(1000);
      await updater.controller.check(true);
    }
    rounds.stop();
    t.mock.timers.tick(1000);
    assert.equal(looks, 3);
    assert.deepEqual(updater.calls, allowed ? ['check', 'check', 'check'] : []);
  }
});

async function installWith(busy, options) {
  const updater = setup({ busy });
  await updater.controller.start();
  await updater.controller.install(options);
  if (updater.calls.includes('schedule-install')) updater.launchScheduledInstall();
  return updater;
}

test('install while agent tasks run stops nothing and asks for confirmation', async () => {
  const updater = await installWith(async () => 3);
  assert.equal(updater.calls.includes('stop'), false);
  assert.equal(updater.calls.includes('install'), false);
  assert.deepEqual(updater.controller.getState(), { status: 'ready', version: '2.0.0', busyTasks: 3 });
});

test('install with unknown agent status needs confirmation like busy', async () => {
  for (const busy of [async () => null, async () => Promise.reject(new Error('daemon unreachable'))]) {
    const updater = await installWith(busy);
    assert.equal(updater.calls.includes('install'), false);
    assert.deepEqual(updater.controller.getState(), { status: 'ready', version: '2.0.0', busyTasks: null });
  }
});

test('confirmed install proceeds while agent tasks run', async () => {
  const updater = await installWith(async () => 3, { confirmed: true });
  assert.deepEqual(updater.calls.slice(-3), ['stop', 'schedule-install', 'install']);
});

async function withBarrier(closeAnswer, { stopFails = false, coreStopFails = false, flush } = {}) {
  const calls = [];
  const controller = createUpdaterController({
    ...(flush
      ? {
          flushEditorBackups: async () => {
            calls.push('flush');
            await flush();
          },
        }
      : {}),
    enabled: true,
    currentVersion: '1.0.0',
    service: {
      checkForUpdates: async () => ({ isUpdateAvailable: true, updateInfo: { version: '2.0.0' } }),
      downloadUpdate: async () => {},
      quitAndInstall: () => calls.push('install'),
    },
    persistence: { get: () => undefined, set() {}, clear() {} },
    core: coreOf({
      hold: async () => {
        calls.push('barrier-close');
        return closeAnswer;
      },
      release: async () => {
        calls.push('barrier-release');
      },
      stop: async ({ abort }) => {
        calls.push(`core-stop${abort ? '-abort' : ''}`);
        if (coreStopFails) throw new Error('core did not exit');
      },
    }),
    stop: async () => {
      calls.push('stop');
      if (stopFails) throw new Error('teardown failed');
    },
    scheduleInstall: (install) => install(),
  });
  await controller.start();
  return { calls, controller };
}

test('barrier busy: nothing is disposed and the hold shows the count', async () => {
  const { calls, controller } = await withBarrier(2);
  await controller.install();
  assert.deepEqual(calls, ['barrier-close']);
  assert.deepEqual(controller.getState(), { status: 'ready', version: '2.0.0', busyTasks: 2 });
});

test('barrier unknown: admission is reopened and nothing is disposed', async () => {
  const { calls, controller } = await withBarrier(null);
  await controller.install();
  assert.deepEqual(calls, ['barrier-close', 'barrier-release']);
  assert.deepEqual(controller.getState(), { status: 'ready', version: '2.0.0', busyTasks: null });
});

test('barrier idle: the old core is gone before the app tears down and the installer runs', async () => {
  const { calls, controller } = await withBarrier(0);
  await controller.install();
  assert.deepEqual(calls, ['barrier-close', 'core-stop', 'stop', 'install']);
});

test('an install has the windows write their editor backups before the old core stops', async () => {
  const { calls, controller } = await withBarrier(0, { flush: async () => {} });
  await controller.install();
  assert.deepEqual(calls, ['barrier-close', 'flush', 'core-stop', 'stop', 'install']);
});

test('an install goes on past windows that cannot answer: not loaded, navigating away, or reported unresponsive', async () => {
  const loading = backupWindow();
  const navigating = backupWindow();
  const hung = backupWindow();
  try {
    navigating.contents.emit('did-finish-load');
    hung.contents.emit('did-finish-load');
    const { calls, controller } = await withBarrier(0, { flush: flushEditorBackups });
    const install = controller.install();
    await Promise.all([navigating.asked, hung.asked]);
    navigating.contents.emit('did-start-navigation', { isMainFrame: true, isSameDocument: false });
    hung.contents.emit('unresponsive');
    await install;
    assert.deepEqual(calls, ['barrier-close', 'flush', 'core-stop', 'stop', 'install']);
  } finally {
    loading.leave();
    navigating.leave();
    hung.leave();
  }
});

test('an abandoned install releases the barrier so the daemon takes work again', async () => {
  const { calls, controller } = await withBarrier(0, { stopFails: true });
  await assert.rejects(controller.install(), /teardown failed/);
  assert.deepEqual(calls, ['barrier-close', 'core-stop', 'stop', 'barrier-release']);
  assert.deepEqual(controller.getState(), { status: 'ready', version: '2.0.0' });
});

test('a core that does not exit stops the install before the app tears down and releases the barrier', async () => {
  const { calls, controller } = await withBarrier(0, { coreStopFails: true });
  await assert.rejects(controller.install(), /core did not exit/);
  assert.deepEqual(calls, ['barrier-close', 'core-stop', 'barrier-release']);
  assert.deepEqual(controller.getState(), { status: 'ready', version: '2.0.0' });
});

test('a confirmed install skips the barrier and aborts the work the user was shown', async () => {
  const { calls, controller } = await withBarrier(5);
  await controller.install({ confirmed: true });
  assert.deepEqual(calls, ['core-stop-abort', 'stop', 'install']);
});

test('unattended install: an unknown hold does not re-enter, a fresh idle view installs once', async () => {
  let view = null;
  const calls = [];
  const logs = [];
  const retries = [];
  const controller = createUpdaterController({
    enabled: true,
    currentVersion: '1.0.0',
    service: {
      checkForUpdates: async () => ({ isUpdateAvailable: true, updateInfo: { version: '2.0.0' } }),
      downloadUpdate: async () => {},
      quitAndInstall: () => calls.push('install'),
    },
    persistence: { get: () => undefined, set() {}, clear() {} },
    core: coreOf({ running: async () => view }),
    stop: async () => {
      calls.push('stop');
    },
    scheduleInstall: (install) => install(),
  });
  startUnattendedInstall(controller, {
    log: (message) => logs.push(message),
    schedule: (retry) => {
      retries.push(retry);
      return () => {};
    },
  });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

  await controller.start();
  await settle();
  assert.deepEqual(calls, []);
  assert.deepEqual(controller.getState(), { status: 'ready', version: '2.0.0', busyTasks: null });
  assert.deepEqual(logs, []);
  assert.equal(retries.length, 1);

  retries.shift()();
  await settle();
  assert.deepEqual(calls, [], 'still unknown: held again, no install');
  assert.equal(retries.length, 1);

  view = 0;
  retries.shift()();
  await settle();
  assert.deepEqual(calls, ['stop', 'install']);
  assert.deepEqual(logs, []);
  assert.equal(retries.length, 0);
});

function unattendedSetup({ view = 0, launchFails = false, stopFails = false } = {}) {
  const calls = [];
  const logs = [];
  const retries = [];
  const cancels = [];
  const controller = createUpdaterController({
    enabled: true,
    currentVersion: '1.0.0',
    service: {
      checkForUpdates: async () => ({ isUpdateAvailable: true, updateInfo: { version: '2.0.0' } }),
      downloadUpdate: async () => {},
      quitAndInstall: () => {
        calls.push('install');
        if (launchFails) throw new Error('launch failed');
      },
    },
    persistence: { get: () => undefined, set() {}, clear() {} },
    core: coreOf({ running: async () => view }),
    stop: async () => {
      calls.push('stop');
      if (stopFails) throw new Error('teardown failed');
    },
    // As in the app: the launch runs on a later turn, after install() has returned.
    scheduleInstall: (install) => setImmediate(install),
  });
  const stopUnattended = startUnattendedInstall(controller, {
    log: (message) => logs.push(message),
    schedule: (retry) => {
      retries.push(retry);
      return () => cancels.push('cancelled');
    },
  });
  return { calls, logs, retries, cancels, controller, stopUnattended };
}
const settleAll = () => new Promise((resolve) => setTimeout(resolve, 0));

test('unattended install: a launch failure is not reinstalled in a loop', async () => {
  const { calls, controller, logs, retries } = unattendedSetup({ launchFails: true });
  await controller.start();
  await settleAll();
  await settleAll();
  assert.deepEqual(calls, ['stop', 'install'], 'one attempt, no second install');
  assert.deepEqual(controller.getState(), { status: 'ready', version: '2.0.0' });
  assert.equal(retries.length, 0);
  assert.deepEqual(logs, []);
});

test('unattended install: a teardown failure is reported once and not retried', async () => {
  const { calls, controller, logs, retries } = unattendedSetup({ stopFails: true });
  await controller.start();
  await settleAll();
  await settleAll();
  assert.deepEqual(calls, ['stop']);
  assert.deepEqual(logs, ['updater unattended install failed']);
  assert.equal(retries.length, 0);
});

test('updater returns to ready when application shutdown cannot complete', async () => {
  const calls = [];
  const controller = createUpdaterController({
    enabled: true,
    currentVersion: '1.0.0',
    service: {
      checkForUpdates: async () => ({ isUpdateAvailable: true, updateInfo: { version: '2.0.0' } }),
      downloadUpdate: async () => {},
      quitAndInstall: () => {
        calls.push('install');
      },
    },
    persistence: { get: () => undefined, set() {}, clear() {} },
    stop: async () => {
      throw new Error('shutdown failed');
    },
  });

  await controller.start();
  await assert.rejects(controller.install(), /shutdown failed/);
  assert.deepEqual(calls, []);
  assert.deepEqual(controller.getState(), { status: 'ready', version: '2.0.0' });
});

test('an install launch that fails after the core stopped and the app was disposed restarts the app', async () => {
  const calls = [];
  const controller = createUpdaterController({
    enabled: true,
    currentVersion: '1.0.0',
    service: {
      checkForUpdates: async () => ({ isUpdateAvailable: true, updateInfo: { version: '2.0.0' } }),
      downloadUpdate: async () => {},
      quitAndInstall: () => {
        throw new Error('installer missing');
      },
    },
    persistence: { get: () => undefined, set() {}, clear() {} },
    core: {
      running: async () => 0,
      hold: async () => 0,
      release: async () => {
        calls.push('release');
      },
      stop: async (options) => {
        calls.push(['core-stop', options.version]);
      },
    },
    stop: async () => {
      calls.push('dispose');
    },
    restartApp: () => calls.push('restart'),
    scheduleInstall: (install) => install(),
  });
  await controller.start();
  await controller.install();
  assert.deepEqual(calls, [['core-stop', '2.0.0'], 'dispose', 'restart']);
  assert.deepEqual(controller.getState(), { status: 'ready', version: '2.0.0' });
});

test('packaged updater dev feeds are limited to credential-free loopback HTTP', () => {
  assert.equal(normalizeUpdaterDevFeed('http://127.0.0.1:9123/feed'), 'http://127.0.0.1:9123/feed');
  assert.equal(normalizeUpdaterDevFeed('https://updates.example.test/feed'), null);
  assert.equal(normalizeUpdaterDevFeed('http://127.0.0.1.example.test/feed'), null);
  assert.equal(normalizeUpdaterDevFeed('http://token@127.0.0.1:9123/feed'), null);
});
