import assert from 'node:assert/strict';
import test from 'node:test';
import v8 from 'node:v8';
import React, { act } from 'react';

import { installTestDom } from './test-support/test-dom.mjs';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { useSessionJobs } from './session-jobs.ts';
import { resetDismissedShellJobsCache } from './background-jobs-dismissed-store.ts';
import { sectionStoreFor } from './section-store.ts';
import { SurfaceActiveContext } from './surface-activity.ts';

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
  let push = () => {};
  let revision = 1;
  window.mixdogDesktop = {
    sections: {
      snapshot: async () => ({
        status: 'ready',
        entries: [{ section: 'agentPool', key: null, revision: 1, value: [] }],
      }),
      subscribe: (listener) => {
        push = listener;
        return () => {};
      },
    },
  };
  t.after(() => {
    defaultSessionLaneStore.clear();
    resetDismissedShellJobsCache();
    globalThis.localStorage = priorStorage;
  });
  return {
    ...dom,
    storage,
    ready: () => sectionStoreFor(window.mixdogDesktop).ready(),
    pool: (value) => {
      revision += 1;
      const entry = { section: 'agentPool', key: null, revision, value };
      return act(async () => push({ kind: 'sections', changes: [{ section: 'agentPool', key: null, entry }] }));
    },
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

test('the clean-up of a hidden session drops the dismissals its listing has superseded', async (t) => {
  const { root, ready, pool, storage } = installJobsHost(t);
  await ready();
  const key = 'mixdog.dismissedShellJobs.lead';
  storage.set(key, JSON.stringify(['agent:a@1']));
  function Probe() {
    useSessionJobs('lead', false);
    return null;
  }
  await act(async () =>
    root.render(React.createElement(SurfaceActiveContext.Provider, { value: false }, React.createElement(Probe)))
  );
  const settled = (sessionId, settledAt, delivered) => ({
    sessionId,
    ownerSessionId: 'lead',
    tag: sessionId,
    agent: 'worker',
    status: 'idle',
    stage: 'idle',
    settledAt,
    delivered,
  });
  await pool([settled('a', 2, false), settled('b', 3, true)]);
  assert.deepEqual(JSON.parse(storage.get(key)), ['agent:b@3']);
});

test('a change of an agent draws the session it works for, and a tick that shows nothing draws none', async (t) => {
  const { root, ready, pool } = installJobsHost(t);
  await ready();
  const draws = { mine: 0, other: 0 };
  const rows = {};
  function Probe({ sessionId }) {
    draws[sessionId] += 1;
    rows[sessionId] = useSessionJobs(sessionId, false).agentRows;
    return null;
  }
  const agent = (owner, fields = {}) => ({
    sessionId: `${owner}-agent`,
    ownerSessionId: owner,
    tag: `${owner}-worker`,
    agent: 'worker',
    status: 'running',
    stage: 'running',
    turnStartedAt: 1,
    ...fields,
  });
  await pool([agent('mine'), agent('other')]);
  await act(async () =>
    root.render(['mine', 'other'].map((sessionId) => React.createElement(Probe, { key: sessionId, sessionId })))
  );
  const drawn = async (...next) => {
    Object.assign(draws, { mine: 0, other: 0 });
    await pool(next);
    return { ...draws };
  };
  assert.equal(rows.mine.length, 1);
  assert.deepEqual(await drawn(agent('mine', { progressAt: 2 }), agent('other')), { mine: 0, other: 0 });
  const changed = await drawn(agent('mine', { awaitingUser: 'approval' }), agent('other'));
  assert.ok(changed.mine > 0);
  assert.equal(changed.other, 0);
});
