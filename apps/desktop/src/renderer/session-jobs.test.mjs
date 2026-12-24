import assert from 'node:assert/strict';
import test from 'node:test';
import v8 from 'node:v8';
import vm from 'node:vm';
import React, { act } from 'react';

import { installTestDom } from './test-support/test-dom.mjs';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { EMPTY_SNAPSHOT } from './desktop-types.ts';
import { useSessionJobs } from './session-jobs.ts';
import { resetDismissedShellJobsCache } from './background-jobs-dismissed-store.ts';
import { agentKindPlace } from './agent-activity-model.ts';
import { sectionStoreFor } from './section-store.ts';

v8.setFlagsFromString('--expose-gc');
const collectGarbage = vm.runInNewContext('gc');
const settleGc = async () => {
  for (let pass = 0; pass < 3; pass += 1) {
    await new Promise((resolve) => setImmediate(resolve));
    collectGarbage();
  }
};
const nextFrame = () => new Promise((resolve) => setTimeout(resolve, 30));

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

test('useSessionJobs releases obsolete full snapshots behind clears and jobs selectors while preserving view identity', async (t) => {
  const { root, ready } = installJobsHost(t);
  await ready();
  const sessionId = 'jobs-retention-session';
  let renders = 0;
  let observed = null;
  function Probe({ id, tick = 0 }) {
    renders += 1;
    const jobs = useSessionJobs(id);
    observed = {
      snapshot: jobs.snapshot,
      shellCount: jobs.shellCount,
      finishedShellCount: jobs.finishedShellCount,
      shellKeys: jobs.shellKeys ? [...jobs.shellKeys] : null,
      rowKeys: jobs.jobRows.map((row) => row.key),
    };
    return React.createElement('div', { 'data-tick': String(tick) }, `${jobs.shellCount}:${jobs.finishedShellCount}`);
  }

  const publish = (patch, tag) => {
    defaultSessionLaneStore.apply({
      sessionId,
      frameSource: 'live',
      snapshot: {
        sessionId,
        transcriptPositioned: true,
        shellJobs: {
          count: 1,
          elapsedLabel: '2s',
          jobs: [{ taskId: 'sh-1', command: 'npm test', cwd: '/repo', startedAt: 100 }],
          finished: [],
        },
        items: [{ id: `row-${tag}`, kind: 'assistant', text: tag.padEnd(4_096, 'a') }],
        ...patch,
      },
    });
    return new WeakRef(defaultSessionLaneStore.get(sessionId));
  };

  // Empty sessionId never subscribes and returns EMPTY_SNAPSHOT with null shellKeys.
  await act(async () => root.render(React.createElement(Probe, { id: '' })));
  assert.deepEqual(defaultSessionLaneStore.subscribedSessionIds(), []);
  assert.equal(observed.snapshot, EMPTY_SNAPSHOT);
  assert.equal(observed.shellKeys, null);

  // First live snapshot renders the jobs view.
  const firstRef = publish({}, 'first');
  await act(async () => root.render(React.createElement(Probe, { id: sessionId })));
  const firstView = observed.snapshot;
  assert.equal(observed.shellCount, 1);
  assert.deepEqual(observed.rowKeys, ['shell:sh-1']);
  assert.deepEqual(observed.shellKeys, ['shell:sh-1']);
  assert.equal('items' in firstView, false, 'jobs view omits transcript items');
  const rendersAfterFirst = renders;

  // Transcript-only update: jobs and clears selectors skip re-renders, keep view identity, and release the old Snapshot.
  const secondRef = await (async () => {
    let ref;
    await act(async () => {
      ref = publish({}, 'second');
      await nextFrame();
    });
    return ref;
  })();
  assert.equal(renders, rendersAfterFirst, 'transcript-only update does not re-render useSessionJobs');
  await act(async () => root.render(React.createElement(Probe, { id: sessionId, tick: 1 })));
  assert.equal(observed.snapshot, firstView, 'the jobs view keeps its identity across unrelated re-renders');
  await settleGc();
  assert.equal(firstRef.deref(), undefined, 'obsolete full Snapshot is released by both clears and jobs selectors');
  assert.notEqual(secondRef.deref(), undefined);

  // Shell job state changes still propagate through jobsSlice.
  await act(async () => {
    publish(
      {
        shellJobs: {
          count: 0,
          elapsedLabel: '',
          jobs: [],
          finished: [
            {
              taskId: 'sh-1',
              command: 'npm test',
              cwd: '/repo',
              startedAt: 100,
              finishedAt: 6_000,
              status: 'completed',
              exitCode: 0,
            },
          ],
        },
      },
      'third'
    );
    await nextFrame();
  });
  assert.equal(observed.shellCount, 0);
  assert.equal(observed.finishedShellCount, 1);
  assert.deepEqual(observed.shellKeys, ['shell:sh-1']);
  await settleGc();
  assert.equal(secondRef.deref(), undefined, 'superseded full Snapshot is released after a jobs change');

  // transcriptClears still resets remembered agent kind ordering without pinning the prior Snapshot.
  const reviewerBefore = agentKindPlace(sessionId, 'reviewer');
  const workerBefore = agentKindPlace(sessionId, 'worker');
  assert.ok(reviewerBefore < workerBefore, 'reviewer was recorded before worker');
  assert.equal(
    agentKindPlace(sessionId, 'reviewer'),
    reviewerBefore,
    'kind places persist while conversation continues'
  );

  const beforeClearRef = new WeakRef(defaultSessionLaneStore.get(sessionId));
  await act(async () => {
    publish({ transcriptClears: 1 }, 'cleared');
    await nextFrame();
  });
  await settleGc();
  assert.equal(beforeClearRef.deref(), undefined, 'pre-clear full Snapshot is released after transcriptClears changes');

  const workerAfter = agentKindPlace(sessionId, 'worker');
  const reviewerAfter = agentKindPlace(sessionId, 'reviewer');
  assert.ok(workerAfter < reviewerAfter, 'transcriptClears resets remembered agent kind order');
});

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

test('useSessionJobs promotes shellKeys from null to authoritative when a preview is replaced by a live lane with identical header fields', async (t) => {
  const { root, ready } = installJobsHost(t);
  await ready();
  const sessionId = 'jobs-preview-promotion';
  let observedKeys = null;
  function Probe() {
    const jobs = useSessionJobs(sessionId);
    observedKeys = jobs.shellKeys ? [...jobs.shellKeys] : null;
    return null;
  }
  const sharedShellJobs = {
    count: 1,
    elapsedLabel: '1s',
    jobs: [{ taskId: 'sh-preview', command: 'echo hi', cwd: '/repo', startedAt: 50 }],
    finished: [],
  };
  defaultSessionLaneStore.seedPreview(sessionId, {
    sessionId,
    shellJobs: sharedShellJobs,
    items: [{ id: 'p1', kind: 'assistant', text: 'preview'.padEnd(4_096, 'p') }],
  });
  const previewRef = new WeakRef(defaultSessionLaneStore.get(sessionId));
  await act(async () => root.render(React.createElement(Probe)));
  assert.equal(observedKeys, null, 'stored preview never exposes authoritative shellKeys');

  await act(async () => {
    defaultSessionLaneStore.apply({
      sessionId,
      frameSource: 'live',
      snapshot: {
        sessionId,
        transcriptPositioned: true,
        shellJobs: sharedShellJobs,
        items: [{ id: 'l1', kind: 'assistant', text: 'live'.padEnd(4_096, 'l') }],
      },
    });
    await nextFrame();
  });
  assert.deepEqual(
    observedKeys,
    ['shell:sh-preview'],
    'live lane promotes shellKeys even with identical header fields'
  );
  await settleGc();
  assert.equal(previewRef.deref(), undefined, 'replaced preview Snapshot is released');
});
