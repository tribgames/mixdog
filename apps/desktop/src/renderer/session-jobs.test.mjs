import assert from 'node:assert/strict';
import test from 'node:test';
import v8 from 'node:v8';
import React, { act } from 'react';

import { installTestDom } from './test-support/test-dom.mjs';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { useSessionJobs } from './session-jobs.ts';
import { resetDismissedShellJobsCache } from './background-jobs-dismissed-store.ts';
import { sectionStoreFor } from './section-store.ts';

v8.setFlagsFromString('--expose-gc');
function installJobsHost(t) {
  const dom = installTestDom(t, { rootId: 'root', globals: { React } });
  const storage = new Map();
  const priorStorage = globalThis.localStorage;
  globalThis.localStorage = {
    getItem: (key) => storage.get(key) ?? null,
    setItem: (key, value) => storage.set(key, value),
  };
  resetDismissedShellJobsCache();
  window.mixdogDesktop = {
    sections: {
      snapshot: async () => ({
        status: 'ready',
        entries: [{ section: 'agentPool', key: null, revision: 1, value: [] }],
      }),
      subscribe: () => () => {},
    },
  };
  t.after(() => {
    defaultSessionLaneStore.clear();
    resetDismissedShellJobsCache();
    globalThis.localStorage = priorStorage;
  });
  return {
    ...dom,
    ready: () => sectionStoreFor(window.mixdogDesktop).ready(),
  };
}

test('a command that has just moved to the background locks the branch at once and is listed five seconds after it started', async (t) => {
  const { root, ready } = installJobsHost(t);
  await ready();
  const sessionId = 'jobs-listed-session';
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 1_000_000 });
  let jobs = null;
  function Probe() {
    jobs = useSessionJobs(sessionId);
    return null;
  }
  defaultSessionLaneStore.apply({
    sessionId,
    frameSource: 'live',
    snapshot: {
      sessionId,
      shellJobs: {
        count: 2,
        jobs: [
          { taskId: 'new', command: 'rg x', startedAt: 999_000 },
          { taskId: 'long', command: 'npm test', startedAt: 900_000 },
        ],
        finished: [],
      },
      items: [],
    },
  });
  const listed = () => [jobs.jobRows.map((row) => row.taskId), jobs.listedShellCount, jobs.shellCount];
  await act(async () => root.render(React.createElement(Probe)));
  assert.deepEqual(listed(), [['long'], 1, 2]);
  await act(async () => t.mock.timers.tick(3_999));
  assert.deepEqual(listed(), [['long'], 1, 2]);
  await act(async () => t.mock.timers.tick(1));
  assert.deepEqual(listed(), [['new', 'long'], 2, 2]);
});
