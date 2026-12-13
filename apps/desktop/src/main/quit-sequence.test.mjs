import assert from 'node:assert/strict';
import test from 'node:test';

import { DESKTOP_IPC } from '../shared/contract-ipc.ts';
import {
  IN_TREE_DAEMON_STOP_GRACE_MS,
  PG_FORCED_STOP_AT_MS,
} from '../shared/core-src/standalone/daemon-stop-budget.mjs';
import { backupWindow } from './test-support/editor-backup-window.mjs';
import { createDesktopQuitSequence, DESKTOP_DAEMON_STOP_TIMEOUT_MS, stopCoreForQuit } from './quit-sequence.ts';

function harness({ teardown } = {}) {
  const events = [];
  const windows = [
    { isDestroyed: () => false, hide: () => events.push('hide:main') },
    { isDestroyed: () => true, hide: () => events.push('hide:destroyed') },
    { isDestroyed: () => false, hide: () => events.push('hide:server') },
  ];
  let finishTeardown;
  const sequence = createDesktopQuitSequence({
    windows: () => windows,
    teardown:
      teardown ??
      (() => {
        events.push('teardown:start');
        return new Promise((resolve) => {
          finishTeardown = () => {
            events.push('teardown:end');
            resolve();
          };
        });
      }),
    exit: () => events.push('exit'),
    relaunch: (sessionId) => events.push(sessionId ? `relaunch:${sessionId}` : 'relaunch'),
    onError: (error) => events.push(`error:${error?.message}`),
  });
  return { events, sequence, finish: () => finishTeardown() };
}

test('a quit hides every window before any teardown starts, then exits once teardown settles', async () => {
  const { events, sequence, finish } = harness();
  const quit = sequence.begin();
  assert.deepEqual(events, ['hide:main', 'hide:server'], 'windows are gone synchronously, nothing torn down yet');
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(events, ['hide:main', 'hide:server', 'teardown:start']);
  assert.equal(sequence.quitting, true);
  // A repeated quit request joins the same sequence.
  assert.equal(sequence.begin(), quit);
  finish();
  await quit;
  assert.deepEqual(events, ['hide:main', 'hide:server', 'teardown:start', 'teardown:end', 'exit']);
});

function quitHarness(events) {
  return createDesktopQuitSequence({
    windows: () => [],
    teardown: async () => events.push('teardown'),
    exit: () => events.push('exit'),
    relaunch: () => {},
  });
}

test('the teardown waits until every window has answered the editor-backup flush or is gone', async () => {
  const events = [];
  const main = backupWindow('main', events);
  const server = backupWindow('server', events);
  try {
    main.load();
    server.load();
    const quit = quitHarness(events).begin();
    await Promise.all([main.asked, server.asked]);
    main.contents.ipc.emit(DESKTOP_IPC.editorBackupsFlushed, {}, 'another request');
    main.answer();
    // Everything the main window's answer starts runs before this check.
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(events, ['flush:main', 'flush:server'], 'the server window has not answered yet');
    // A crashed renderer counts as answered.
    server.contents.emit('render-process-gone');
    await quit;
    assert.deepEqual(events, ['flush:main', 'flush:server', 'teardown', 'exit']);
  } finally {
    main.leave();
    server.leave();
  }
});

test('a window that cannot answer counts as answered: not loaded, navigating away, or reported unresponsive', async () => {
  const events = [];
  const loading = backupWindow('loading', events);
  const navigating = backupWindow('navigating', events);
  const hung = backupWindow('hung', events);
  try {
    navigating.load();
    hung.load();
    const quit = quitHarness(events).begin();
    await Promise.all([navigating.asked, hung.asked]);
    navigating.contents.emit('did-start-navigation', { isMainFrame: true, isSameDocument: false });
    hung.contents.emit('unresponsive');
    await quit;
    assert.deepEqual(events, ['flush:navigating', 'flush:hung', 'teardown', 'exit'], 'the loading window is not asked');
  } finally {
    loading.leave();
    navigating.leave();
    hung.leave();
  }
});

test('a window reloaded after it was reported unresponsive is asked again', async () => {
  const events = [];
  const reloaded = backupWindow('reloaded', events);
  try {
    reloaded.load();
    reloaded.contents.emit('unresponsive');
    reloaded.contents.emit('did-start-navigation', { isMainFrame: true, isSameDocument: false });
    reloaded.load();
    const quit = quitHarness(events).begin();
    await reloaded.asked;
    reloaded.answer();
    await quit;
    assert.deepEqual(events, ['flush:reloaded', 'teardown', 'exit']);
  } finally {
    reloaded.leave();
  }
});

test('a failing teardown still exits', async () => {
  const { events, sequence } = harness({
    teardown: async () => {
      throw new Error('detach failed');
    },
  });
  await sequence.begin();
  assert.deepEqual(events, ['hide:main', 'hide:server', 'error:detach failed', 'exit']);
});

test('a second launch during the teardown relaunches once instead of reviving the quitting app', async () => {
  const { events, sequence, finish } = harness();
  assert.equal(sequence.secondInstance(), false, 'while running, the caller activates its window');
  const quit = sequence.begin();
  assert.equal(sequence.secondInstance(), true);
  assert.equal(sequence.secondInstance(), true);
  await new Promise((resolve) => setImmediate(resolve));
  finish();
  await quit;
  assert.deepEqual(
    events.filter((event) => event === 'relaunch' || event === 'exit'),
    ['relaunch', 'exit']
  );
});

test('a session link clicked during the teardown is opened by the relaunch', async () => {
  const { events, sequence, finish } = harness();
  const quit = sequence.begin();
  assert.equal(sequence.secondInstance('sess_1'), true);
  assert.equal(sequence.secondInstance(null), true, 'a plain launch after it keeps the link');
  assert.equal(sequence.secondInstance('sess_2'), true);
  await new Promise((resolve) => setImmediate(resolve));
  finish();
  await quit;
  assert.deepEqual(
    events.filter((event) => event.startsWith('relaunch') || event === 'exit'),
    ['relaunch:sess_2', 'exit'],
    'one relaunch, opening the latest link'
  );
  // A launch arriving after the teardown, while the process is ending, still relaunches.
  const late = harness();
  const lateQuit = late.sequence.begin();
  await new Promise((resolve) => setImmediate(resolve));
  late.finish();
  await lateQuit;
  assert.equal(late.sequence.secondInstance('sess_3'), true);
  assert.equal(late.sequence.secondInstance('sess_4'), true);
  assert.deepEqual(
    late.events.filter((event) => event.startsWith('relaunch') || event === 'exit'),
    ['exit', 'relaunch:sess_3']
  );
});

function stopHarness({ request = 'sent', error = null, exits = true, requestMs = 40 } = {}) {
  const events = [];
  let clock = 1_000;
  const outcomes = [];
  return {
    events,
    outcomes,
    run: () =>
      stopCoreForQuit({
        now: () => clock,
        request: async (timeoutMs) => {
          events.push(`request:${timeoutMs}`);
          clock += requestMs;
          return { request, error, elapsedMs: requestMs };
        },
        exit: async (remainingMs) => {
          events.push(`exit-wait:${remainingMs}`);
          clock += exits ? 300 : remainingMs;
          return exits;
        },
        record: (outcome) => {
          events.push('record');
          outcomes.push(outcome);
        },
      }),
  };
}

test('a quit asks the core to stop, waits for its exit within the remaining time, and records the outcome before the app exits', async () => {
  const stop = stopHarness();
  const events = stop.events;
  const sequence = createDesktopQuitSequence({
    windows: () => [],
    teardown: async () => {
      events.push('teardown');
      await stop.run();
    },
    exit: () => events.push('exit'),
    relaunch: () => {},
  });
  await sequence.begin();
  assert.deepEqual(events, [
    `teardown`,
    `request:${DESKTOP_DAEMON_STOP_TIMEOUT_MS}`,
    `exit-wait:${DESKTOP_DAEMON_STOP_TIMEOUT_MS - 40}`,
    'record',
    'exit',
  ]);
  assert.deepEqual(stop.outcomes, [
    {
      request: 'sent',
      error: null,
      requestMs: 40,
      exited: true,
      elapsedMs: 340,
      timeoutMs: DESKTOP_DAEMON_STOP_TIMEOUT_MS,
    },
  ]);
});

test('a core that does not leave within the wait is recorded as not exited, with the refusal that explains it', async () => {
  const stop = stopHarness({ request: 'refused', error: 'mixdogd: the core refused', exits: false });
  const outcome = await stop.run();
  assert.equal(outcome.exited, false);
  assert.equal(outcome.request, 'refused');
  assert.equal(outcome.error, 'mixdogd: the core refused');
  assert.equal(
    outcome.elapsedMs,
    DESKTOP_DAEMON_STOP_TIMEOUT_MS,
    'the wait ends at the limit, the request counted in it'
  );
  assert.equal(stop.outcomes.length, 1);
});

test('the in-tree daemon stop wait stays bounded: a measured healthy shutdown is ~0.6 s', () => {
  assert.ok(DESKTOP_DAEMON_STOP_TIMEOUT_MS >= 1_000 && DESKTOP_DAEMON_STOP_TIMEOUT_MS <= 5_000);
  // The one contract with the core: the launcher's wait, from which the core derives its database fallback point (5000 - 800 = 4200 ms).
  assert.equal(DESKTOP_DAEMON_STOP_TIMEOUT_MS, IN_TREE_DAEMON_STOP_GRACE_MS);
  assert.equal(PG_FORCED_STOP_AT_MS, 4_200);
});

test('a teardown that never settles still exits once its bound passes, after the timeout hook', async () => {
  const events = [];
  const sequence = createDesktopQuitSequence({
    windows: () => [],
    teardown: () => new Promise(() => events.push('teardown:hung')),
    exit: () => events.push('exit'),
    relaunch: () => events.push('relaunch'),
    teardownTimeoutMs: 20,
    onTeardownTimeout: () => events.push('timeout'),
  });
  await sequence.begin();
  assert.deepEqual(events, ['teardown:hung', 'timeout', 'exit']);
});

test('an async teardown timeout hook completes before exit even if teardown settles mid-kill', async () => {
  const events = [];
  let finishTeardown;
  let finishTimeoutHook;
  const sequence = createDesktopQuitSequence({
    windows: () => [],
    teardown: () =>
      new Promise((resolve) => {
        events.push('teardown:start');
        finishTeardown = () => {
          events.push('teardown:resolved');
          resolve();
        };
      }),
    exit: () => events.push('exit'),
    relaunch: () => {},
    teardownTimeoutMs: 20,
    onTeardownTimeout: () =>
      new Promise((resolve) => {
        events.push('timeout:start');
        finishTimeoutHook = () => {
          events.push('timeout:done');
          resolve();
        };
      }),
  });
  const quit = sequence.begin();
  await new Promise((resolve) => setTimeout(resolve, 40));
  assert.deepEqual(events, ['teardown:start', 'timeout:start']);
  // Teardown finishing mid-kill (e.g. parent PID exited before grandchildren) must not exit before timeout hook finishes.
  finishTeardown();
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(events, ['teardown:start', 'timeout:start', 'teardown:resolved']);
  finishTimeoutHook();
  await quit;
  assert.deepEqual(events, ['teardown:start', 'timeout:start', 'teardown:resolved', 'timeout:done', 'exit']);
});

test('a teardown that settles within its bound never fires the timeout hook', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const events = [];
  const sequence = createDesktopQuitSequence({
    windows: () => [],
    teardown: async () => events.push('teardown'),
    exit: () => events.push('exit'),
    relaunch: () => {},
    teardownTimeoutMs: 1_000,
    onTeardownTimeout: () => events.push('timeout'),
  });
  await sequence.begin();
  t.mock.timers.tick(1_000);
  assert.deepEqual(events, ['teardown', 'exit']);
});
