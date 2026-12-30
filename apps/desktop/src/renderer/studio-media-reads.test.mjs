import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { useStudioMediaJobs } from './studio-media-state.ts';
import { catalogStorageKey } from './catalog-storage-scope.ts';
import { readStudioAssetMask, readStudioAssetReferences } from './studio-draft-cache.ts';
import { cacheHostJobOutputs, mediaJobHostFor, retireHostJob } from './studio-media-job-host.ts';
import * as jobHost from './studio-media-job-host.ts';
import { useStudioCompletedJobRequests } from './studio-pane-asset-actions.ts';
import { useStudioBoards, useStudioBoardsWatch } from './studio-boards.ts';
import { screenNoticeText } from './ErrorNotice.tsx';
import { MEDIA_JOBS_FEED_ID } from '../shared/contract-sections.ts';
import { scopedFeedPush } from '../shared/core-lanes/scoped-sections.ts';
import { sectionsSourceFromFoldStore } from './section-store-model.ts';
import { createPhoneSections } from '../../../mobile/src/phone-sections.ts';

const job = (index, extra = {}) => ({
  id: typeof index === 'string' ? index : `job-${index}`,
  status: 'running',
  kind: 'image',
  lane: 'lane',
  model: 'model',
  progress: 0,
  assetId: null,
  error: null,
  ...extra,
});

/** `StatePublisher` shape: `(section, key)` with a revision, removed with `entry: null`. */
function mediaCore({
  initial = [],
  initialStatus = 'ready',
  snapshotFails = false,
  snapshotFailsLate = false,
  refuse = [],
  transportFails = [],
  deferSnapshots = false,
} = {}) {
  // A snapshot read that is still in flight while the pushes arrive, and fails afterwards.
  let failLate = () => undefined;
  const lateGate = snapshotFailsLate
    ? new Promise((_, reject) => {
        failLate = () => reject(new Error('core unreachable'));
      })
    : null;
  const listeners = new Set();
  const held = new Map();
  const feedCalls = [];
  let status = initialStatus;
  let transportFailSet = new Set(transportFails);
  let refuseSet = new Set(refuse);
  let defer = deferSnapshots;
  let revision = 0;
  for (const value of initial) {
    held.set(value.id, { section: 'mediaJobs', key: value.id, revision: ++revision, value });
  }
  const emit = (payload) => {
    for (const listener of [...listeners]) listener(payload);
  };
  const push = (changes) => emit({ kind: 'sections', changes });
  const emitSnapshot = (feedId, ...jobs) => {
    const changes = jobs.map((value) => {
      const entry = { section: 'mediaJobs', key: value.id, revision: ++revision, value, fromSnapshot: true };
      held.set(value.id, entry);
      return { section: 'mediaJobs', key: value.id, entry };
    });
    emit(scopedFeedPush(changes, { feedId, event: 'snapshot' }));
  };
  const emitReset = (feedId) => emit(scopedFeedPush([], { feedId, event: 'reset' }));
  const emitAbsent = (feedId, ...removedIds) => {
    const changes = removedIds.map((id) => {
      held.delete(id);
      return { section: 'mediaJobs', key: id, entry: null };
    });
    emit(scopedFeedPush(changes, { feedId, event: 'absent' }));
  };
  const emitReplace = (entries = [...held.values()], epoch = 'e-next') => {
    emit({ kind: 'replace', stage: 'begin' });
    emit({ kind: 'replace', stage: 'chunk', entries });
    emit({ kind: 'replace', stage: 'commit', epoch });
  };
  return {
    feedCalls,
    failSnapshot: () => failLate(),
    setDeferSnapshots: (next) => {
      defer = next;
    },
    setTransportFails: (ids) => {
      transportFailSet = new Set(ids);
    },
    setRefuse: (ids) => {
      refuseSet = new Set(ids);
    },
    setStatus: (nextStatus) => {
      status = nextStatus;
      emit({ kind: 'status', status });
    },
    emitSnapshot,
    emitReset,
    emitAbsent,
    emitReplace,
    sections: {
      core: async () => false,
      snapshot: async () => {
        if (snapshotFails) throw new Error('core unreachable');
        if (lateGate) await lateGate;
        return { status, entries: [...held.values()] };
      },
      subscribe: (next) => {
        listeners.add(next);
        return () => void listeners.delete(next);
      },
      call: async (method, params) => {
        feedCalls.push({ method, params });
        // Main answers `absent` for a feed the core does not hold and rejects when the request itself failed.
        if (method === 'feed/subscribe' && transportFailSet.has(params.feedId)) throw new Error('core unreachable');
        const absent = method === 'feed/subscribe' && refuseSet.has(params.feedId);
        if (method === 'feed/subscribe' && !absent && !defer) {
          queueMicrotask(() => emit(scopedFeedPush([], { feedId: params.feedId, event: 'snapshot' })));
        }
        return { absent };
      },
    },
    set: (...jobs) =>
      push(
        jobs.map((value) => {
          const entry = { section: 'mediaJobs', key: value.id, revision: ++revision, value };
          held.set(value.id, entry);
          return { section: 'mediaJobs', key: value.id, entry };
        })
      ),
    setSnapshot: (...jobs) => emitSnapshot(MEDIA_JOBS_FEED_ID, ...jobs),
    remove: (id) => {
      held.delete(id);
      push([{ section: 'mediaJobs', key: id, entry: null }]);
    },
  };
}

async function mountJobs(
  context,
  {
    initial = [],
    initialStatus = 'ready',
    refreshAssetKind = async () => {},
    snapshotFails = false,
    snapshotFailsLate = false,
    refuse = [],
    transportFails = [],
    deferSnapshots = false,
    invokeCapability,
    /** Another hook the pane runs on the same jobs and api, its answer kept as `state.extra`. */
    extra,
  } = {}
) {
  const { restore } = installTestDom(null, { html: '<!doctype html><main></main>' });
  const core = mediaCore({
    initial,
    initialStatus,
    snapshotFails,
    snapshotFailsLate,
    refuse,
    transportFails,
    deferSnapshots,
  });
  const errors = [];
  const refreshed = [];
  const written = new Map();
  const referenceStore = {
    read: async (key) => written.get(key),
    write: async (key, value) => void written.set(key, value),
    remove: async (key) => void written.delete(key),
  };
  const state = { current: null };
  // The panel hands the hook stable callbacks and a stable `api`/`assets`; a fresh one per render would re-arm it.
  // Unless a test stocks it, the store holds no results, so a run that left the feed is looked for there and lost.
  const emptyStore = async ({ capability }) => ({
    ok: true,
    value: capability === 'listMediaAssets' ? { assets: [], total: 0 } : undefined,
  });
  const api = { sections: core.sections, invokeCapability: invokeCapability ?? emptyStore };
  let currentAssets = [];
  let currentActive = true;
  const stableRefresh = async (kind) => {
    refreshed.push(kind);
    return refreshAssetKind(kind);
  };
  const setError = (notice) => errors.push(screenNoticeText(notice));
  function Harness({ active, assets }) {
    state.current = useStudioMediaJobs({
      active,
      api,
      assets,
      referenceStore,
      refreshAssetKind: stableRefresh,
      setError,
    });
    if (extra) state.extra = extra(state.current.jobs, api);
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  context.after(async () => {
    await act(async () => root.unmount());
    restore();
  });
  await act(async () => root.render(React.createElement(Harness, { active: currentActive, assets: currentAssets })));
  const setAssets = async (next) => {
    currentAssets = next;
    await act(async () => root.render(React.createElement(Harness, { active: currentActive, assets: currentAssets })));
  };
  const setActive = async (next) => {
    currentActive = next;
    await act(async () => root.render(React.createElement(Harness, { active: currentActive, assets: currentAssets })));
  };
  // The pushes land on the event loop, so a step waits for the macrotask the store's delivery takes.
  const drain = () => act(async () => new Promise((resolve) => setImmediate(resolve)));
  const unmount = () => act(async () => root.unmount());
  return { api, core, errors, referenceStore, refreshed, setActive, setAssets, state, drain, unmount, written };
}

test('Studio follows every running job from the core push, however many, with no read of its own', async (context) => {
  const { core, state, drain, errors, refreshed } = await mountJobs(context);
  const jobs = Array.from({ length: 35 }, (_, index) => job(index));
  await act(async () => state.current.setJobs(jobs));
  await drain();
  core.set(...jobs.map((entry) => ({ ...entry, progress: 1 })));
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ progress }) => progress),
    jobs.map(() => 1)
  );
  core.set(...jobs.map((entry) => ({ ...entry, progress: 2 })));
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ progress }) => progress),
    jobs.map(() => 2)
  );
  assert.deepEqual(errors, []);
  assert.deepEqual(refreshed, [], 'running jobs refresh no asset list');
  assert.deepEqual(
    core.feedCalls,
    [{ method: 'feed/subscribe', params: { feedId: MEDIA_JOBS_FEED_ID } }],
    'subscribes once to the shared media:jobs feed regardless of job count'
  );
});

test('a job the core reports done lands its asset, and a refresh that fails is surfaced with the jobs left as they were', async (context) => {
  let failing = true;
  const { core, state, drain, errors, refreshed } = await mountJobs(context, {
    refreshAssetKind: async () => {
      if (failing) throw new Error('asset list unavailable');
    },
  });
  await act(async () => state.current.setJobs([job(0), job(1)]));
  await drain();
  core.set(job(0, { status: 'done', progress: 100, assetId: 'asset-0' }));
  await drain();
  assert.deepEqual(errors, ['asset list unavailable']);
  assert.deepEqual(refreshed, ['image']);
  assert.deepEqual(
    state.current.jobs.map(({ status }) => status),
    ['running', 'running'],
    'nothing is applied from a failed read'
  );
  failing = false;
  core.set(job(0, { status: 'done', progress: 100, assetId: 'asset-0' }), job(1, { progress: 40 }));
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ status, progress }) => [status, progress]),
    [
      ['done', 100],
      ['running', 40],
    ]
  );
});

test('a queued job is followed from its place in line through its start until its asset lands', async (context) => {
  const { core, state, drain, errors, refreshed } = await mountJobs(context);
  await act(async () => state.current.setJobs([job(0, { status: 'queued', startedAt: null })]));
  await drain();
  core.set(job(0, { status: 'running', startedAt: 5 }));
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ status, startedAt }) => [status, startedAt]),
    [['running', 5]]
  );
  core.set(job(0, { status: 'done', progress: 100, assetId: 'asset-0' }));
  await drain();
  assert.deepEqual(refreshed, ['image']);
  assert.equal(state.current.jobs[0].status, 'done');
  assert.deepEqual(errors, []);
});

// Node read a job every 1.5 s: the first null read keeps it running with its progress, the second marks it lost.
const tick = (ms) => act(async () => void context_timers.tick(ms));
let context_timers;
const withTimers = (context) => {
  context.mock.timers.enable({ apis: ['setTimeout'] });
  context_timers = context.mock.timers;
};

test('a job the core does not hold keeps running with its progress through the first null read and is lost on the second, 1.5 s later', async (context) => {
  withTimers(context);
  const { core, state, drain } = await mountJobs(context);
  core.set(job(0));
  await act(async () => state.current.setJobs([job(0), job(1, { progress: 7 })]));
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ status, progress }) => [status, progress]),
    [
      ['running', 0],
      ['running', 7],
    ],
    'the first null read'
  );
  await tick(1_499);
  await drain();
  assert.equal(state.current.jobs[1].status, 'running', 'not before the second read');
  await tick(1);
  await drain();
  const [watched, silent] = state.current.jobs;
  assert.equal(watched.status, 'running', 'a job held by the core is not lost');
  assert.equal(silent.status, 'failed');
  assert.match(silent.error, /Interrupted by restart\./);
  core.set(job(0, { progress: 10 }));
  await drain();
  assert.equal(state.current.jobs[0].progress, 10);
});

test('a job the core announced and then removed without a result is lost on the second read; an entry in between resets the count', async (context) => {
  withTimers(context);
  const { core, state, drain } = await mountJobs(context);
  await act(async () => state.current.setJobs([job(0)]));
  await drain();
  core.set(job(0, { progress: 10 }));
  await drain();
  core.remove('job-0');
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ status, progress }) => [status, progress]),
    [['running', 10]],
    'the first null read'
  );
  core.set(job(0, { progress: 20 }));
  await drain();
  await tick(1_500);
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ status, progress }) => [status, progress]),
    [['running', 20]],
    'an entry resets the count'
  );
  core.remove('job-0');
  await drain();
  await tick(1_499);
  await drain();
  assert.equal(state.current.jobs[0].status, 'running');
  await tick(1);
  await drain();
  assert.equal(state.current.jobs[0].status, 'failed', 'the second null read in a row');
});

test('a job removed, restored and removed again is lost 1.5 s after its latest removal, not 1.5 s after the first', async (context) => {
  withTimers(context);
  const { core, state, drain } = await mountJobs(context);
  await act(async () => state.current.setJobs([job(0)]));
  await drain();
  core.set(job(0, { progress: 10 }));
  await drain();
  core.remove('job-0');
  await drain();
  await tick(500);
  core.set(job(0, { progress: 20 }));
  await drain();
  await tick(500);
  core.remove('job-0');
  await drain();
  await tick(500);
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ status, progress }) => [status, progress]),
    [['running', 20]],
    '1500 ms after the first removal is only 500 ms after the latest'
  );
  await tick(999);
  await drain();
  assert.equal(state.current.jobs[0].status, 'running', 'not before 1.5 s after the latest removal');
  await tick(1);
  await drain();
  assert.equal(state.current.jobs[0].status, 'failed');
});

test('a status read that fails after the updates arrived is surfaced and keeps the progress already received', async (context) => {
  const failed = await mountJobs(context, { snapshotFailsLate: true });
  await act(async () => failed.state.current.setJobs([job(0)]));
  await failed.drain();
  failed.core.set(job(0, { progress: 40 }));
  await failed.drain();
  failed.core.set(job(0, { progress: 55 }));
  await failed.drain();
  assert.deepEqual(failed.errors, []);
  assert.deepEqual(
    failed.state.current.jobs.map(({ status, progress }) => [status, progress]),
    [['running', 55]]
  );
  failed.core.failSnapshot();
  await failed.drain();
  assert.deepEqual(failed.errors, ['core unreachable']);
  assert.deepEqual(
    failed.state.current.jobs.map(({ status, progress }) => [status, progress]),
    [['running', 55]]
  );
});

test('a feed request that fails in transport is a status error and leaves the job running', async (context) => {
  withTimers(context);
  const { state, drain, errors } = await mountJobs(context, {
    transportFails: [MEDIA_JOBS_FEED_ID],
  });
  await act(async () => state.current.setJobs([job(0)]));
  await drain();
  await tick(1_500);
  await drain();
  assert.ok(errors.length >= 1 && errors.every((entry) => entry === 'core unreachable'));
  assert.deepEqual(
    state.current.jobs.map(({ status }) => status),
    ['running']
  );
});

test('an in-flight run started outside this pane appears with progress and lands its result without touching local references', async (context) => {
  const { core, state, drain, refreshed, setAssets, written } = await mountJobs(context);
  await drain();
  core.set(job('ext-1', { status: 'queued', startedAt: null, prompt: 'From agent', boardId: 'board-a' }));
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ id, status, prompt, boardId, request }) => [id, status, prompt, boardId, request]),
    [['ext-1', 'queued', 'From agent', 'board-a', undefined]]
  );
  core.set(job('ext-1', { status: 'running', startedAt: 10, progress: 45, prompt: 'From agent', boardId: 'board-a' }));
  await drain();
  assert.equal(state.current.jobs[0].progress, 45);
  core.set(
    job('ext-1', {
      status: 'done',
      startedAt: 10,
      progress: 100,
      assetId: 'asset-ext',
      prompt: 'From agent',
      boardId: 'board-a',
    })
  );
  await drain();
  assert.deepEqual(refreshed, ['image']);
  assert.equal(written.size, 0, 'an external run must not overwrite another pane’s cached references');
  assert.equal(state.current.jobs[0].status, 'done');
  await setAssets([{ id: 'asset-ext', kind: 'image' }]);
  assert.deepEqual(state.current.jobs, [], 'the pending slot clears once its asset is in the gallery');
});

test('a failed external run can be dismissed and stays dismissed while it remains in mediaJobs', async (context) => {
  const { core, state, drain } = await mountJobs(context);
  await drain();
  core.set(job('ext-fail', { status: 'running', progress: 15, prompt: 'Storm' }));
  await drain();
  core.set(job('ext-fail', { status: 'failed', progress: 15, error: 'quota exceeded', prompt: 'Storm' }));
  await drain();
  assert.equal(state.current.jobs[0].status, 'failed');
  assert.equal(state.current.jobs[0].error, 'quota exceeded');
  await act(async () => state.current.setJobs((current) => current.filter((entry) => entry.id !== 'ext-fail')));
  assert.deepEqual(state.current.jobs, []);
  // Another job updates while `ext-fail` is still in the core's 10-minute terminal table.
  core.set(job('ext-next', { status: 'running', progress: 5 }));
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ id }) => id),
    ['ext-next']
  );
});

test('the late picture of a timed-out run refreshes the gallery though its tile was dismissed, and the tile stays away', async (context) => {
  const { core, state, drain, errors, refreshed } = await mountJobs(context);
  await drain();
  const timedOut = { status: 'failed', recovered: true, errorCode: 'MEDIA_TIMEOUT', error: 'timed out' };
  core.set(job('late', timedOut));
  await drain();
  assert.equal(state.current.jobs[0].status, 'failed');
  await act(async () => state.current.setJobs([]));
  await drain();
  assert.deepEqual(refreshed, []);
  core.set(job('late', { status: 'done', recovered: true, progress: 100, assetId: 'late-1' }));
  await drain();
  assert.deepEqual(refreshed, ['image'], 'the open gallery reads the late picture');
  assert.deepEqual(state.current.jobs, [], 'the dismissed tile does not come back');
  core.set(job('other'));
  await drain();
  assert.deepEqual(refreshed, ['image'], 'the same result is read once');
  assert.deepEqual(errors, []);
});

test('the late item of a batch refreshes the gallery after the batch landed or was listed as ended', async (context) => {
  const partial = (id) =>
    job(id, { status: 'done', recovered: true, progress: 100, assetId: 'a', assetIds: ['a', 'b'] });
  const whole = (id) => ({ ...partial(id), assetIds: ['a', 'b', 'c'] });
  const { core, state, drain, refreshed, setAssets } = await mountJobs(context, { initial: [partial('listed')] });
  await drain();
  assert.deepEqual(refreshed, []);
  core.set(whole('listed'));
  await drain();
  assert.deepEqual(refreshed, ['image'], 'one that had ended before the pane opened');
  core.set(partial('landed'));
  await drain();
  core.set(whole('landed'));
  await drain();
  assert.equal(refreshed.length, 3, 'one that landed here without a tile');
  await act(async () => state.current.setJobs([job('shown')]));
  await drain();
  core.set(partial('shown'));
  await drain();
  core.set(whole('shown'));
  await drain();
  assert.equal(refreshed.length, 5, 'one whose tile still waits for its first picture');
  await setAssets([{ id: 'a', kind: 'image' }]);
  assert.deepEqual(state.current.jobs, []);
});

test('a run canceled outside this pane is dropped from pending jobs', async (context) => {
  const { core, state, drain } = await mountJobs(context);
  await drain();
  core.set(job('ext-cancel', { status: 'running', progress: 20 }));
  await drain();
  assert.equal(state.current.jobs.length, 1);
  core.set(job('ext-cancel', { status: 'canceled', progress: 20, error: 'canceled' }));
  await drain();
  assert.deepEqual(state.current.jobs, []);
});

test('a run already in flight on mount appears immediately while older terminal runs stay hidden', async (context) => {
  const { state, drain, refreshed } = await mountJobs(context, {
    initial: [
      job('old-done', { status: 'done', progress: 100, assetId: 'old-asset' }),
      job('old-failed', { status: 'failed', error: 'old failure' }),
      job('old-canceled', { status: 'canceled', error: 'canceled' }),
      job('live-running', { status: 'running', progress: 30, prompt: 'Still going' }),
    ],
  });
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ id, status, progress, prompt }) => [id, status, progress, prompt]),
    [['live-running', 'running', 30, 'Still going']]
  );
  assert.deepEqual(refreshed, []);
});

test('a run this pane started shows once with live progress and retry request intact even when its push arrives first', async (context) => {
  const { core, state, drain, written } = await mountJobs(context);
  await drain();
  const request = {
    lane: 'lane',
    kind: 'image',
    model: 'model',
    prompt: 'A fox',
    options: {},
    references: [{ base64: 'AAAA', mime: 'image/png', url: 'data:image/png;base64,AAAA' }],
  };
  core.set(job('local-1', { status: 'running', progress: 25, prompt: 'A fox' }));
  await drain();
  await act(async () =>
    state.current.setJobs((current) => [{ ...job('local-1', { progress: 0 }), request }, ...current])
  );
  assert.equal(state.current.jobs.length, 1, 'never duplicated');
  assert.equal(state.current.jobs[0].progress, 25, 'keeps the fresher progress from the live push');
  assert.deepEqual(state.current.jobs[0].request, request, 'keeps the local retry request');
  core.set(job('local-1', { status: 'done', progress: 100, assetId: 'asset-local', prompt: 'A fox' }));
  await drain();
  assert.equal(written.size, 1, 'writes local references when the local run finishes');
});

test('multiple active Studio panes share one media:jobs feed subscription until the last pane leaves', async (context) => {
  const { restore } = installTestDom(null, { html: '<!doctype html><div id="a"></div><div id="b"></div>' });
  const core = mediaCore();
  const api = { sections: core.sections };
  const assets = [];
  const refreshAssetKind = async () => [];
  const setError = () => undefined;
  const stateA = { current: null };
  const stateB = { current: null };
  function Pane({ slot }) {
    slot.current = useStudioMediaJobs({ active: true, api, assets, refreshAssetKind, setError });
    return null;
  }
  const rootA = createRoot(document.querySelector('#a'));
  const rootB = createRoot(document.querySelector('#b'));
  context.after(async () => {
    await act(async () => {
      rootA.unmount();
      rootB.unmount();
    });
    restore();
  });
  const drain = () => act(async () => new Promise((resolve) => setImmediate(resolve)));
  await act(async () => rootA.render(React.createElement(Pane, { slot: stateA })));
  await act(async () => rootB.render(React.createElement(Pane, { slot: stateB })));
  await drain();
  assert.deepEqual(core.feedCalls, [{ method: 'feed/subscribe', params: { feedId: MEDIA_JOBS_FEED_ID } }]);
  await act(async () => rootB.unmount());
  await drain();
  assert.deepEqual(
    core.feedCalls,
    [{ method: 'feed/subscribe', params: { feedId: MEDIA_JOBS_FEED_ID } }],
    'closing one pane does not unsubscribe the remaining pane'
  );
  core.set(job('shared-1', { status: 'running', progress: 60 }));
  await drain();
  assert.equal(stateA.current.jobs[0]?.progress, 60);
  await act(async () => rootA.unmount());
  await drain();
  assert.deepEqual(core.feedCalls, [
    { method: 'feed/subscribe', params: { feedId: MEDIA_JOBS_FEED_ID } },
    { method: 'feed/unsubscribe', params: { feedId: MEDIA_JOBS_FEED_ID } },
  ]);
});

test('a count=2 run with a reference caches its reference under every output id in assetIds', async (context) => {
  const { core, referenceStore, state, drain } = await mountJobs(context);
  const reference = { base64: 'AAAA', mime: 'image/png', url: 'data:image/png;base64,AAAA' };
  const request = {
    lane: 'lane',
    kind: 'image',
    model: 'model',
    prompt: 'Two variations',
    options: { count: 2 },
    references: [reference],
  };
  await act(async () => state.current.setJobs([{ ...job('bundle-1', { options: { count: 2 } }), request }]));
  await drain();
  core.set(
    job('bundle-1', {
      status: 'done',
      progress: 100,
      assetId: 'asset-first',
      assetIds: ['asset-first', 'asset-second'],
    })
  );
  await drain();
  assert.deepEqual(await readStudioAssetReferences('asset-first', referenceStore), [
    { base64: 'AAAA', mime: 'image/png' },
  ]);
  assert.deepEqual(await readStudioAssetReferences('asset-second', referenceStore), [
    { base64: 'AAAA', mime: 'image/png' },
  ]);
});

test('a failed media:jobs subscribe while link is down retries on reconnect so outside runs appear and missing local runs mark lost', async (context) => {
  withTimers(context);
  const { core, state, drain } = await mountJobs(context, {
    initialStatus: 'reconnecting',
    transportFails: [MEDIA_JOBS_FEED_ID],
  });
  await drain();
  await act(async () => state.current.setJobs([job('local-missing')]));
  await drain();
  await tick(1_500);
  await drain();
  assert.equal(state.current.jobs[0].status, 'running', 'not marked lost while link is down');

  // Link recovers: media:jobs re-subscribes, outside runs appear, and missing local run marks lost after 1.5 s.
  core.setTransportFails([]);
  core.setStatus('ready');
  await drain();
  core.set(job('outside-after-reconnect', { status: 'running', progress: 20, prompt: 'Back online' }));
  await drain();
  assert.ok(
    state.current.jobs.some((entry) => entry.id === 'outside-after-reconnect' && entry.progress === 20),
    'outside runs appear after reconnect retry'
  );
  await tick(1_500);
  await drain();
  assert.equal(
    state.current.jobs.find((entry) => entry.id === 'local-missing')?.status,
    'failed',
    'missing local run is marked lost once media:jobs is subscribed'
  );
});

test('a run that completes before startMediaJob attaches request still caches references and edit mask for every output', async (context) => {
  const { core, referenceStore, state, drain, setAssets } = await mountJobs(context);
  await drain();
  const mask = 'data:image/png;base64,MASK';
  const request = {
    lane: 'lane',
    kind: 'image',
    model: 'model',
    prompt: 'Fast edit',
    options: { count: 2 },
    references: [{ base64: 'REF1', mime: 'image/png', url: 'data:image/png;base64,REF1' }],
    edit: { sourceAssetId: 'src-1', mask },
  };
  // Job runs and completes via media:jobs before startMediaJob's reply attaches `request`.
  core.set(job('fast-1', { status: 'running', progress: 50 }));
  await drain();
  core.set(
    job('fast-1', {
      status: 'done',
      progress: 100,
      assetId: 'out-1',
      assetIds: ['out-1', 'out-2'],
    })
  );
  await drain();
  // Even if the gallery already cleared the done slot before startMediaJob replied, attaching request replays the writes.
  await setAssets([
    { id: 'out-1', kind: 'image' },
    { id: 'out-2', kind: 'image' },
  ]);
  await act(async () =>
    state.current.setJobs((current) => [{ ...job('fast-1', { progress: 0 }), request }, ...current])
  );
  await drain();
  assert.deepEqual(await readStudioAssetReferences('out-1', referenceStore), [{ base64: 'REF1', mime: 'image/png' }]);
  assert.deepEqual(await readStudioAssetReferences('out-2', referenceStore), [{ base64: 'REF1', mime: 'image/png' }]);
  assert.deepEqual(await readStudioAssetMask('out-1', referenceStore), mask);
  assert.deepEqual(await readStudioAssetMask('out-2', referenceStore), mask);
});

test('a fast external run arriving only as failed shows live while snapshot failures stay ignored', async (context) => {
  const { core, state, drain } = await mountJobs(context, {
    initial: [job('initial-failed', { status: 'failed', error: 'old failure' })],
  });
  await drain();
  // A delayed feed/snapshot frame carrying another pre-existing failure also stays hidden.
  core.setSnapshot(job('snapshot-failed', { status: 'failed', error: 'from snapshot' }));
  await drain();
  assert.deepEqual(state.current.jobs, []);

  // A live failure that arrived without an earlier running frame is adopted and can be dismissed.
  core.set(job('fast-fail', { status: 'failed', error: 'rate limited', prompt: 'Quick prompt' }));
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ id, status, error, prompt }) => [id, status, error, prompt]),
    [['fast-fail', 'failed', 'rate limited', 'Quick prompt']]
  );
  await act(async () => state.current.setJobs((current) => current.filter((entry) => entry.id !== 'fast-fail')));
  assert.deepEqual(state.current.jobs, []);
});

test('when media:jobs is absent on an older core, Studio falls back to per-job media:<jobId> feeds', async (context) => {
  withTimers(context);
  const { core, state, drain } = await mountJobs(context, {
    refuse: [MEDIA_JOBS_FEED_ID],
  });
  await drain();
  await act(async () => state.current.setJobs([job('legacy-1')]));
  await drain();
  assert.ok(
    core.feedCalls.some((c) => c.method === 'feed/subscribe' && c.params.feedId === 'media:legacy-1'),
    'subscribes to per-job media:<jobId> when media:jobs is absent'
  );
  core.set(job('legacy-1', { status: 'running', progress: 45 }));
  await drain();
  await tick(1_500);
  await drain();
  assert.equal(state.current.jobs[0].status, 'running', 'does not falsely mark running job lost');
  assert.equal(state.current.jobs[0].progress, 45);
  core.set(job('legacy-1', { status: 'done', progress: 100, assetId: 'asset-legacy' }));
  await drain();
  assert.equal(state.current.jobs[0].status, 'done');
  assert.ok(
    core.feedCalls.some((c) => c.method === 'feed/unsubscribe' && c.params.feedId === 'media:legacy-1'),
    'unsubscribes from per-job feed once done'
  );
  assert.ok(
    !core.feedCalls.some((c) => c.method === 'feed/unsubscribe' && c.params.feedId === MEDIA_JOBS_FEED_ID),
    'does not unsubscribe an absent media:jobs feed'
  );
});

test('on an older core a run whose own feed opens after its start answer is asked for again before it is lost', async (context) => {
  withTimers(context);
  const { core, state, drain } = await mountJobs(context, {
    refuse: [MEDIA_JOBS_FEED_ID, 'media:late-1', 'media:gone-1'],
  });
  await drain();
  await act(async () => state.current.setJobs([job('late-1'), job('gone-1')]));
  await drain();
  // The core now holds late-1's feed; gone-1's never opens.
  core.setRefuse([MEDIA_JOBS_FEED_ID, 'media:gone-1']);
  await tick(1_500);
  await drain();
  const status = (id) => state.current.jobs.find((entry) => entry.id === id)?.status;
  assert.equal(status('late-1'), 'running', 'a feed that opened late is not reported lost');
  assert.equal(status('gone-1'), 'failed', 'a feed absent twice is lost');
  core.set(job('late-1', { progress: 30 }));
  await drain();
  await tick(1_500);
  await drain();
  assert.equal(status('late-1'), 'running');
  assert.equal(state.current.jobs.find((entry) => entry.id === 'late-1').progress, 30);
});

test('useStudioBoardsWatch re-reads board counts only when a mediaJobs entry reaches done, not on progress steps', async (context) => {
  const { restore } = installTestDom(null, { html: '<!doctype html><main></main>' });
  Object.defineProperty(document, 'visibilityState', { value: 'visible', configurable: true });
  const core = mediaCore();
  let boardReads = 0;
  const api = {
    sections: core.sections,
    invokeCapability: async ({ capability }) => {
      if (capability === 'listMediaBoards') {
        boardReads += 1;
        return { ok: true, value: { total: 0, boards: [] } };
      }
      return { ok: true, value: undefined };
    },
  };
  function Probe() {
    useStudioBoardsWatch(api, true);
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  context.after(async () => {
    await act(async () => root.unmount());
    restore();
  });
  const drain = () => act(async () => new Promise((resolve) => setImmediate(resolve)));
  await act(async () => root.render(React.createElement(Probe)));
  await drain();

  core.set(job('agent-1', { status: 'queued', progress: 0 }));
  await drain();
  core.set(job('agent-1', { status: 'running', progress: 25 }));
  await drain();
  core.set(job('agent-1', { status: 'running', progress: 60 }));
  await drain();
  core.set(job('agent-failed', { status: 'failed', error: 'err' }));
  await drain();
  core.set(job('agent-canceled', { status: 'canceled' }));
  await drain();
  assert.equal(boardReads, 0, 'queued, progress, failed, and canceled pushes trigger zero board reads');

  core.set(job('agent-1', { status: 'done', progress: 100, assetId: 'a-1' }));
  await drain();
  assert.equal(boardReads, 1, 'reaching done triggers one board read');

  // Subsequent progress ticks on another job while agent-1 remains done must not re-read.
  core.set(job('agent-2', { status: 'running', progress: 10 }));
  await drain();
  core.set(job('agent-2', { status: 'running', progress: 50 }));
  await drain();
  core.remove('agent-1');
  await drain();
  assert.equal(boardReads, 1, 'progress on another job and sweeping an old done job trigger zero board reads');
});

test('a run that finishes while a board read is under way still shows in the board count', async (context) => {
  const { restore } = installTestDom(null, { html: '<!doctype html><main></main>' });
  Object.defineProperty(document, 'visibilityState', { value: 'visible', configurable: true });
  const core = mediaCore();
  const totals = [3, 4];
  let boardReads = 0;
  let releaseFirstRead = () => undefined;
  const firstRead = new Promise((resolve) => {
    releaseFirstRead = resolve;
  });
  const api = {
    sections: core.sections,
    invokeCapability: async ({ capability }) => {
      if (capability !== 'listMediaBoards') return { ok: true, value: undefined };
      const total = totals[boardReads];
      boardReads += 1;
      if (boardReads === 1) await firstRead;
      return { ok: true, value: { total, boards: [] } };
    },
  };
  const shown = { current: null };
  function Probe() {
    useStudioBoardsWatch(api, true);
    shown.current = useStudioBoards(api, false);
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  context.after(async () => {
    await act(async () => root.unmount());
    restore();
  });
  const drain = () => act(async () => new Promise((resolve) => setImmediate(resolve)));
  await act(async () => root.render(React.createElement(Probe)));
  await drain();

  // Focus reads the counts before the run lands; the run finishes while that read is still out.
  await act(async () => window.dispatchEvent(new window.Event('focus')));
  await drain();
  core.set(job('agent-1', { status: 'done', progress: 100, assetId: 'a-1' }));
  await drain();
  await act(async () => releaseFirstRead());
  await drain();
  await drain();
  assert.equal(shown.current.total, 4, 'the count includes the run that finished during the earlier read');
});

test('a healthy run is not marked lost while the feed snapshot is delayed or across a disconnect', async (context) => {
  withTimers(context);
  const { core, state, drain } = await mountJobs(context, { deferSnapshots: true });
  await drain();
  // Local start reply arrives before media:jobs delivers its snapshot.
  await act(async () => state.current.setJobs([job('slow-snap-1')]));
  await drain();

  // More than 1.5s elapses before the snapshot lands: the run must stay running.
  await tick(3_000);
  await drain();
  assert.equal(
    state.current.jobs.find((entry) => entry.id === 'slow-snap-1')?.status,
    'running',
    'delayed feed/snapshot must not trigger a false lost verdict'
  );

  // An empty snapshot lands (first null read starts), then the connection drops before 1.5s.
  core.emitSnapshot(MEDIA_JOBS_FEED_ID);
  await drain();
  await tick(1_000);
  core.setStatus('reconnecting');
  await drain();
  await tick(2_000);
  await drain();
  assert.equal(
    state.current.jobs.find((entry) => entry.id === 'slow-snap-1')?.status,
    'running',
    'disconnect cancels the pending loss timer'
  );

  // Reconnect delivers the run in the new snapshot: it stays healthy.
  core.setStatus('ready');
  core.emitReset(MEDIA_JOBS_FEED_ID);
  await drain();
  await tick(2_000);
  assert.equal(
    state.current.jobs.find((entry) => entry.id === 'slow-snap-1')?.status,
    'running',
    'reconnected feed waits for its new snapshot before running loss checks'
  );
  core.emitSnapshot(MEDIA_JOBS_FEED_ID, job('slow-snap-1', { progress: 45 }));
  await drain();
  await tick(2_000);
  await drain();
  assert.equal(state.current.jobs.find((entry) => entry.id === 'slow-snap-1')?.status, 'running');
  assert.equal(state.current.jobs.find((entry) => entry.id === 'slow-snap-1')?.progress, 45);
});

test('references and edit mask are written for every output even after the pane that started the run closes', async (context) => {
  const { restore } = installTestDom(null, { html: '<!doctype html><main></main>' });
  const core = mediaCore();
  const written = new Map();
  const referenceStore = {
    read: async (key) => written.get(key),
    write: async (key, value) => void written.set(key, value),
  };
  const api = { sections: core.sections };
  const stateA = { current: null };
  const stateB = { current: null };
  const refreshedB = [];
  const noopRefresh = async () => [];
  const refreshB = async (kind) => {
    refreshedB.push(kind);
    return [];
  };
  const noopError = () => undefined;

  function PaneA() {
    stateA.current = useStudioMediaJobs({
      active: true,
      api,
      assets: [],
      referenceStore,
      refreshAssetKind: noopRefresh,
      setError: noopError,
    });
    return null;
  }
  function PaneB() {
    stateB.current = useStudioMediaJobs({
      active: true,
      api,
      assets: [],
      referenceStore,
      refreshAssetKind: refreshB,
      setError: noopError,
    });
    return null;
  }

  const host = document.querySelector('main');
  const rootA = createRoot(host.appendChild(document.createElement('div')));
  const rootB = createRoot(host.appendChild(document.createElement('div')));
  context.after(async () => {
    await act(async () => rootA.unmount());
    await act(async () => rootB.unmount());
    restore();
  });
  const drain = () => act(async () => new Promise((resolve) => setImmediate(resolve)));

  await act(async () => {
    rootA.render(React.createElement(PaneA));
    rootB.render(React.createElement(PaneB));
  });
  await drain();

  const request = {
    lane: 'gemini',
    kind: 'image',
    model: 'm',
    prompt: 'masked edit',
    options: {},
    references: [{ base64: 'REF1', mime: 'image/png', url: 'data:image/png;base64,REF1' }],
    edit: { mode: 'inpaint', mask: 'data:image/png;base64,MASK1' },
  };
  await act(async () => stateA.current.setJobs([job('multi-1', { request })]));
  await drain();

  // Pane A closes before the run finishes; Pane B stays open.
  await act(async () => rootA.unmount());
  await drain();

  core.set(job('multi-1', { status: 'done', progress: 100, assetId: 'out-1', assetIds: ['out-1', 'out-2'] }));
  await drain();
  await drain();

  assert.equal(
    (await readStudioAssetReferences('out-1', referenceStore)).length,
    1,
    'first output gets references written after starter pane closed'
  );
  assert.equal(
    (await readStudioAssetReferences('out-2', referenceStore)).length,
    1,
    'second output gets references written after starter pane closed'
  );
  assert.equal(
    await readStudioAssetMask('out-1', referenceStore),
    'data:image/png;base64,MASK1',
    'first output gets edit mask'
  );
  assert.equal(
    await readStudioAssetMask('out-2', referenceStore),
    'data:image/png;base64,MASK1',
    'second output gets edit mask'
  );
  assert.deepEqual(refreshedB, ['image']);

  // Even when NO Studio pane remains open, a started referenced run still writes its outputs and cleans up its feed.
  const rootSolo = createRoot(host.appendChild(document.createElement('div')));
  const stateSolo = { current: null };
  function PaneSolo() {
    stateSolo.current = useStudioMediaJobs({
      active: true,
      api,
      assets: [],
      referenceStore,
      refreshAssetKind: noopRefresh,
      setError: noopError,
    });
    return null;
  }
  await act(async () => rootB.unmount());
  await act(async () => rootSolo.render(React.createElement(PaneSolo)));
  await drain();
  await act(async () => stateSolo.current.setJobs([job('solo-1', { request })]));
  await drain();
  await act(async () => rootSolo.unmount());
  await drain();

  core.set(
    job('solo-1', { status: 'done', progress: 100, assetId: 'solo-out-1', assetIds: ['solo-out-1', 'solo-out-2'] })
  );
  await drain();
  await drain();

  assert.equal(
    (await readStudioAssetReferences('solo-out-1', referenceStore)).length,
    1,
    'headless watcher writes references for first output'
  );
  assert.equal(
    (await readStudioAssetReferences('solo-out-2', referenceStore)).length,
    1,
    'headless watcher writes references for second output'
  );
  assert.equal(await readStudioAssetMask('solo-out-1', referenceStore), 'data:image/png;base64,MASK1');
  assert.equal(await readStudioAssetMask('solo-out-2', referenceStore), 'data:image/png;base64,MASK1');
  assert.ok(
    core.feedCalls.some((c) => c.method === 'feed/unsubscribe' && c.params.feedId === MEDIA_JOBS_FEED_ID),
    'headless watcher unsubscribes once all pending referenced runs settle'
  );
});

test('a run first seen as done lands into the gallery immediately even while another run is in flight', async (context) => {
  const { core, refreshed, state, drain } = await mountJobs(context);
  await drain();
  // Another unrelated run is currently active.
  await act(async () => state.current.setJobs([job('other-running')]));
  core.set(job('other-running', { progress: 20 }));
  await drain();

  // Core folded queued/running/done for folded-1 so done is its very first live event.
  core.set(job('folded-1', { status: 'done', progress: 100, assetId: 'folded-asset-1' }));
  await drain();
  await drain();

  assert.deepEqual(refreshed, ['image'], 'first-seen live done refreshes the gallery immediately');
  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'folded-1'),
    false,
    'folded done job lands into the gallery without leaving a stuck pending tile'
  );
  assert.equal(
    state.current.jobs.find((entry) => entry.id === 'other-running')?.status,
    'running',
    'unrelated in-flight run stays untouched'
  );
});

test('pane upgrades from per-run feeds to media:jobs on reconnect and falls back when a reconnected core lacks it', async (context) => {
  const { core, state, drain } = await mountJobs(context, { refuse: [MEDIA_JOBS_FEED_ID] });
  await drain();
  await act(async () => state.current.setJobs([job('up-1')]));
  await drain();

  assert.ok(
    core.feedCalls.some((c) => c.method === 'feed/subscribe' && c.params.feedId === 'media:up-1'),
    'starts on per-run feed when media:jobs is absent'
  );

  // Reconnect to a newer core that supports media:jobs.
  core.setRefuse([]);
  core.setStatus('reconnecting');
  await drain();
  core.setStatus('ready');
  await drain();
  await drain();

  assert.ok(
    core.feedCalls.filter((c) => c.method === 'feed/subscribe' && c.params.feedId === MEDIA_JOBS_FEED_ID).length >= 2,
    'retries media:jobs on reconnect'
  );
  assert.ok(
    core.feedCalls.some((c) => c.method === 'feed/unsubscribe' && c.params.feedId === 'media:up-1'),
    'releases per-run feed once media:jobs snapshot lands'
  );

  // Now reconnect back to an older core where replayed media:jobs is answered absent.
  core.setRefuse([MEDIA_JOBS_FEED_ID]);
  core.emitReset(MEDIA_JOBS_FEED_ID);
  core.emitAbsent(MEDIA_JOBS_FEED_ID);
  await drain();
  await drain();

  assert.equal(
    core.feedCalls.filter((c) => c.method === 'feed/subscribe' && c.params.feedId === 'media:up-1').length,
    2,
    'falls back to media:up-1 for the active run when media:jobs turns absent'
  );
  // A subsequent new run also subscribes its per-run feed.
  await act(async () => state.current.setJobs([job('up-1'), job('up-2')]));
  await drain();
  assert.ok(
    core.feedCalls.some((c) => c.method === 'feed/subscribe' && c.params.feedId === 'media:up-2'),
    'later runs also open per-run feeds after fallback'
  );
});

test('phone handover downgrades from media:jobs to per-run feeds and upgrades back on newer core', async (context) => {
  const { restore } = installTestDom(null, { html: '<!doctype html><main></main>' });
  const absentError = Object.assign(new Error('invalid params'), {
    detail: { kind: 'rpc', data: { reason: 'invalidParams' } },
  });
  const fakePhoneClient = (name, supportsAllJobs) => {
    const events = new Set();
    const changes = new Set();
    const calls = [];
    const client = {
      name,
      status: { state: 'ready' },
      calls,
      store: {
        sections: () => [],
        section: () => undefined,
        appFeed: () => ({ epoch: `epoch-${name}` }),
        subscribe: (fn) => {
          changes.add(fn);
          return () => void changes.delete(fn);
        },
      },
      on: (fn) => {
        events.add(fn);
        return () => void events.delete(fn);
      },
      emit: (event) => {
        for (const fn of [...events]) fn(event);
      },
      call: async (method, params) => {
        calls.push({ method, params });
        if (method === 'feed/subscribe' && params.feedId === MEDIA_JOBS_FEED_ID && !supportsAllJobs) {
          throw absentError;
        }
        if (method === 'feed/subscribe') {
          queueMicrotask(() =>
            client.emit({
              type: 'notification',
              notification: {
                method: 'feed/snapshot',
                feed: { id: params.feedId },
                params: { feedId: params.feedId, state: { sections: [] } },
              },
            })
          );
        }
        return { ok: true };
      },
    };
    return client;
  };

  let current = fakePhoneClient('new-1', true);
  const clientListeners = new Set();
  const phoneBoot = {
    start: async () => ({ client: current }),
    client: () => current,
    onPairingReset: () => () => {},
    onClient: (fn) => {
      clientListeners.add(fn);
      fn(current);
      return () => void clientListeners.delete(fn);
    },
    replace: (next) => {
      current = next;
      for (const fn of [...clientListeners]) fn(next);
    },
  };

  const phoneSections = createPhoneSections(phoneBoot, sectionsSourceFromFoldStore);
  const api = { sections: phoneSections };
  const state = { current: null };
  const noopRefresh = async () => [];
  const noopError = () => undefined;
  function Harness() {
    state.current = useStudioMediaJobs({
      active: true,
      api,
      assets: [],
      refreshAssetKind: noopRefresh,
      setError: noopError,
    });
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  context.after(async () => {
    await act(async () => root.unmount());
    restore();
  });
  const drain = () => act(async () => new Promise((resolve) => setImmediate(resolve)));

  await act(async () => root.render(React.createElement(Harness)));
  await drain();
  assert.ok(
    current.calls.some((c) => c.method === 'feed/subscribe' && c.params.feedId === MEDIA_JOBS_FEED_ID),
    'initial newer phone core subscribes media:jobs'
  );

  await act(async () => state.current.setJobs([job('ph-1')]));
  await drain();

  // Handover to an older core lacking media:jobs.
  const older = fakePhoneClient('old-2', false);
  await act(async () => phoneBoot.replace(older));
  await drain();
  await drain();

  assert.ok(
    older.calls.some((c) => c.method === 'feed/subscribe' && c.params.feedId === 'media:ph-1'),
    'downgrades to media:ph-1 after phone handover to older core'
  );
  // A later run started while on the older core also opens its own feed.
  await act(async () => state.current.setJobs([job('ph-1'), job('ph-2')]));
  await drain();
  assert.ok(
    older.calls.some((c) => c.method === 'feed/subscribe' && c.params.feedId === 'media:ph-2'),
    'subsequent run opens media:ph-2 on older phone core'
  );

  // Handover back to a newer core offering media:jobs.
  const newer = fakePhoneClient('new-3', true);
  await act(async () => phoneBoot.replace(newer));
  await drain();
  await drain();

  assert.ok(
    newer.calls.some((c) => c.method === 'feed/subscribe' && c.params.feedId === MEDIA_JOBS_FEED_ID),
    'upgrades back to media:jobs on handover to newer phone core'
  );
  assert.ok(
    newer.calls.some((c) => c.method === 'feed/unsubscribe' && c.params.feedId === 'media:ph-1'),
    'releases per-run feed once upgraded media:jobs snapshot lands on newer phone core'
  );
});

test('a run that finished and was swept while the pane was inactive is not reported lost on return', async (context) => {
  withTimers(context);
  let storedAssets = [];
  const { state, setActive, drain, referenceStore } = await mountJobs(context, {
    refreshAssetKind: async () => [],
    invokeCapability: async ({ capability }) => {
      if (capability === 'listMediaAssets')
        return { ok: true, value: { assets: storedAssets, total: storedAssets.length } };
      return { ok: true, value: undefined };
    },
  });
  await drain();

  const request = {
    lane: 'gemini',
    kind: 'image',
    model: 'm',
    prompt: 'swept image',
    options: {},
    references: [{ base64: 'REF-S', mime: 'image/png', url: 'data:image/png;base64,REF-S' }],
    edit: { mode: 'inpaint', mask: 'data:image/png;base64,MASK-S' },
  };
  await act(async () => state.current.setJobs([job('swept-1', { request }), job('truly-lost-1')]));
  await drain();

  // Pane becomes inactive; swept-1 finishes, saves its asset, and is swept from mediaJobs while truly-lost-1 vanished.
  await setActive(false);
  storedAssets = [{ id: 'asset-swept-1', kind: 'image', jobId: 'swept-1', createdAt: 50 }];
  await drain();

  // Pane returns: media:jobs snapshot is empty (both jobs absent).
  await setActive(true);
  await drain();
  await tick(1_500);
  await drain();
  await drain();

  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'swept-1'),
    false,
    'finished swept job is resolved cleanly instead of marked lost'
  );
  assert.equal(
    (await readStudioAssetReferences('asset-swept-1', referenceStore)).length,
    1,
    'references are still written for swept finished job'
  );
  assert.equal(await readStudioAssetMask('asset-swept-1', referenceStore), 'data:image/png;base64,MASK-S');
  assert.equal(
    state.current.jobs.find((entry) => entry.id === 'truly-lost-1')?.status,
    'failed',
    'a genuinely lost run with no saved asset is still marked failed'
  );
});

test('a clip run found finished in the store after the feed swept it keeps its clips for Regenerate, whatever board is shown', async (context) => {
  withTimers(context);
  let storedAssets = [];
  const { state, setActive, drain } = await mountJobs(context, {
    // The board shown is another one: its refresh lists none of the run's results.
    refreshAssetKind: async () => [],
    invokeCapability: async ({ capability }) => {
      if (capability === 'listMediaAssets')
        return { ok: true, value: { assets: storedAssets, total: storedAssets.length } };
      return { ok: true, value: undefined };
    },
    extra: (jobs, api) => useStudioCompletedJobRequests(jobs, api),
  });
  await drain();
  const clip = { kind: 'audio', mime: 'audio/mpeg', name: 'beat.mp3', base64: 'YmVhdA==' };
  const request = {
    lane: 'dreamina',
    kind: 'video',
    model: 'seedance',
    prompt: 'dance to the beat',
    options: {},
    references: [],
    clips: [clip],
  };
  await act(async () => state.current.setJobs([job('clip-swept', { kind: 'video', request })]));
  await drain();

  // Disconnected while the run finishes, saves its result on its own board and is swept from the feed.
  await setActive(false);
  storedAssets = [{ id: 'clip-out-1', kind: 'video', jobId: 'clip-swept', createdAt: 50 }];
  await drain();
  await setActive(true);
  await drain();
  await tick(1_500);
  await drain();
  await drain();

  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'clip-swept'),
    false,
    'the run left the queue'
  );
  assert.deepEqual(state.extra({ id: 'clip-out-1', jobId: 'clip-swept' })?.clips, [clip], 'its result keeps the clips');
});

test('a store search that loses a later page lets the run go and keeps its clips on the results it found and on its run', async (context) => {
  withTimers(context);
  const storedAssets = [
    { id: 'clip-part-1', kind: 'video', jobId: 'clip-partial', createdAt: 100 },
    ...Array.from({ length: 70 }, (_, index) => ({
      id: `older-${index}`,
      kind: 'video',
      jobId: `o-${index}`,
      createdAt: 90 - index,
    })),
  ];
  const { state, drain } = await mountJobs(context, {
    // The board shown is another one: its refresh lists none of the run's results.
    refreshAssetKind: async () => [],
    invokeCapability: async ({ capability, args = [] }) => {
      if (capability !== 'listMediaAssets') return { ok: true, value: undefined };
      const { limit = 60, offset = 0 } = args[0] ?? {};
      if (offset > 0) throw new Error('media store temporarily unavailable');
      return { ok: true, value: { assets: storedAssets.slice(offset, offset + limit), total: storedAssets.length } };
    },
    extra: (jobs, api) => useStudioCompletedJobRequests(jobs, api),
  });
  await drain();
  const clip = { kind: 'audio', mime: 'audio/mpeg', name: 'beat.mp3', base64: 'YmVhdA==' };
  const request = {
    lane: 'dreamina',
    kind: 'video',
    model: 'seedance',
    prompt: 'p',
    options: {},
    references: [],
    clips: [clip],
  };
  await act(async () => state.current.setJobs([job('clip-partial', { kind: 'video', request })]));
  await drain();
  await tick(1_500);
  await drain();
  await drain();

  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'clip-partial'),
    false,
    'the tile does not stay running'
  );
  assert.deepEqual(
    state.extra({ id: 'clip-part-1', jobId: 'clip-partial' })?.clips,
    [clip],
    'the result found keeps the clips'
  );
  assert.deepEqual(
    state.extra({ id: 'clip-hidden', jobId: 'clip-partial' })?.clips,
    [clip],
    'and one the lost page hid'
  );
});

test('every way a run ends forgets the results it wrote', async () => {
  const host = mediaJobHostFor({ sections: {} });
  const written = new Map();
  const store = {
    read: async (key) => written.get(key),
    write: async (key, value) => void written.set(key, value),
    remove: async (key) => void written.delete(key),
  };
  const request = {
    lane: 'gemini',
    kind: 'image',
    model: 'm',
    prompt: 'p',
    options: {},
    references: [{ base64: 'UkVG', mime: 'image/png', url: 'data:image/png;base64,UkVG' }],
  };
  // A first result landed before the run's whole set was known, then the run failed.
  await cacheHostJobOutputs(host, 'job-partial', ['partial-out'], request, store, false);
  assert.ok(host.writtenReferenceAssets.has('partial-out'));
  retireHostJob(host, 'job-partial');
  assert.equal(host.writtenReferenceAssets.has('partial-out'), false, 'a failed run forgets what it wrote');
});

test('a late write for a deleted result is refused in either order, among the latest deleted results the host keeps', async () => {
  const host = mediaJobHostFor({ sections: {} });
  const written = new Map();
  let writesWait = null;
  const store = {
    read: async (key) => written.get(key),
    write: async (key, value) => {
      if (writesWait) await writesWait;
      written.set(key, value);
    },
    remove: async (key) => void written.delete(key),
  };

  // The write is on its way when its result is deleted: it is undone as it lands.
  let land = () => undefined;
  writesWait = new Promise((resolve) => {
    land = resolve;
  });
  const writing = cacheHostJobOutputs(host, 'job-late', ['late-out'], pictureRequest, store, false);
  await jobHost.removeHostResults(host, ['late-out'], store);
  writesWait = null;
  land();
  await writing;
  assert.equal(written.has('asset:late-out'), false, 'the late write is undone');

  // The result is deleted first: a replay from another pane or a late answer writes nothing.
  await jobHost.removeHostResults(host, ['early-out'], store);
  await cacheHostJobOutputs(host, 'job-early', ['early-out'], pictureRequest, store, true);
  assert.equal(written.has('asset:early-out'), false, 'the replay is refused');

  // The set keeps only the latest deleted results: the oldest goes as later ones come.
  const later = Array.from({ length: jobHost.MAX_DELETED_RESULTS }, (_, index) => `gone-${index}`);
  await jobHost.removeHostResults(host, later, store);
  assert.equal(host.deletedResults.size, jobHost.MAX_DELETED_RESULTS, 'bounded');
  assert.equal(host.deletedResults.has('late-out'), false, 'the oldest deletions are forgotten');
  assert.equal(host.deletedResults.has(`gone-${jobHost.MAX_DELETED_RESULTS - 1}`), true, 'the latest kept');
});

const clipRequest = (clip) => ({
  lane: 'dreamina',
  kind: 'video',
  model: 'seedance',
  prompt: 'p',
  options: {},
  references: [],
  clips: [clip],
});
const beat = { kind: 'audio', mime: 'audio/mpeg', name: 'beat.mp3', base64: 'YmVhdA==' };
const pictureRequest = {
  lane: 'gemini',
  kind: 'image',
  model: 'm',
  prompt: 'p',
  options: {},
  references: [{ base64: 'UkVG', mime: 'image/png', url: 'data:image/png;base64,UkVG' }],
};

test('a start answer that comes after its result was deleted does not write that result again', async (context) => {
  const { api, state, drain, written } = await mountJobs(context);
  await drain();
  const host = mediaJobHostFor(api);
  const dropKeys = {
    read: async () => undefined,
    write: async () => undefined,
    remove: async (key) => void written.delete(key),
  };
  // The result is deleted while the start answer is still on its way; the answer names the finished run.
  await jobHost.removeHostResults(host, ['answered-out'], dropKeys);
  await act(async () =>
    state.current.setJobs((current) => [
      job('answered-run', { status: 'done', progress: 100, assetIds: ['answered-out'], request: pictureRequest }),
      ...current,
    ])
  );
  await drain();
  assert.equal(written.has('asset:answered-out'), false, 'its references are not written again');

  // The answer lands first and the result is deleted after: its references go.
  await act(async () =>
    state.current.setJobs((current) => [
      job('answered-first', { status: 'done', progress: 100, assetIds: ['first-out'], request: pictureRequest }),
      ...current,
    ])
  );
  await drain();
  assert.equal(written.has('asset:first-out'), true, 'written while it exists');
  await jobHost.removeHostResults(host, ['first-out'], dropKeys);
  assert.equal(written.has('asset:first-out'), false, 'gone with it');
});

test('results deleted without their run are matched to it when its whole list is known, in either order', async (context) => {
  const { api, core, referenceStore, state, drain } = await mountJobs(context);
  await drain();
  const host = mediaJobHostFor(api);
  const inputsOf = (jobId) => jobHost.studioResultInputs(host, { id: '', jobId });
  const listed = (id) => job(id, { kind: 'video', request: clipRequest(beat) });
  core.set(job('bulk-a', { kind: 'video' }), job('bulk-b', { kind: 'video' }));
  await drain();
  await act(async () => state.current.setJobs([listed('bulk-a'), listed('bulk-b')]));
  await drain();

  // A bulk delete names only ids, before the run's whole list is known.
  await jobHost.removeHostResults(host, ['bulk-a-1', 'bulk-a-2'], referenceStore);
  core.set(job('bulk-a', { kind: 'video', status: 'done', progress: 100, assetIds: ['bulk-a-1', 'bulk-a-2'] }));
  await drain();
  await drain();
  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'bulk-a'),
    false,
    'the run whose results are all gone leaves'
  );
  assert.equal(inputsOf('bulk-a'), null, 'with its request and clips');

  // The whole list is known first, then a bulk delete names the ids.
  core.set(job('bulk-b', { kind: 'video', status: 'done', progress: 100, assetIds: ['bulk-b-1', 'bulk-b-2'] }));
  await drain();
  await drain();
  assert.deepEqual(inputsOf('bulk-b')?.clips, [beat], 'its inputs are on its results');
  await jobHost.removeHostResults(host, ['bulk-b-1', 'bulk-b-2'], referenceStore);
  await drain();
  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'bulk-b'),
    false,
    'it leaves'
  );
  assert.equal(inputsOf('bulk-b'), null);
});

test('a run that failed after saving results keeps inputs only while one of them survives, in either order', async (context) => {
  const { api, core, referenceStore, state, drain } = await mountJobs(context);
  await drain();
  const host = mediaJobHostFor(api);
  const listed = (id) => job(id, { kind: 'video', request: clipRequest(beat) });
  const failed = (id, assetIds) => job(id, { kind: 'video', status: 'failed', error: 'quota', assetIds });
  core.set(job('part-a', { kind: 'video' }), job('part-b', { kind: 'video' }));
  await drain();
  await act(async () => state.current.setJobs([listed('part-a'), listed('part-b')]));
  await drain();

  // Its results are deleted before the failure reports them.
  await jobHost.removeHostResults(host, ['part-b-1', 'part-b-2'], referenceStore);
  core.set(failed('part-b', ['part-b-1', 'part-b-2']));
  await drain();
  await drain();
  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'part-b'),
    false,
    'it leaves'
  );
  assert.equal(jobHost.studioResultInputs(host, { id: '', jobId: 'part-b' }), null, 'keeping nothing');

  // It fails with two results saved, then they are deleted one by one.
  core.set(failed('part-a', ['part-a-1', 'part-a-2']));
  await drain();
  await drain();
  await jobHost.removeHostResults(host, ['part-a-1'], referenceStore);
  await drain();
  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'part-a'),
    true,
    'one surviving result keeps the failed tile'
  );
  assert.deepEqual(jobHost.studioResultInputs(host, { id: 'part-a-2' })?.clips, [beat], 'and the inputs on it');
  await jobHost.removeHostResults(host, ['part-a-2'], referenceStore);
  await drain();
  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'part-a'),
    false,
    'none surviving takes the run away'
  );
  assert.equal(host.runInputs.has('part-a'), false, 'with its inputs');
});

test('a run leaves the list at its first shown result as it did before, and its later results still get its clips', async (context) => {
  const { api, core, referenceStore, setAssets, state, drain } = await mountJobs(context, {
    extra: (jobs, api) => useStudioCompletedJobRequests(jobs, api),
  });
  await drain();
  const host = mediaJobHostFor(api);
  core.set(job('two-out', { kind: 'video' }));
  await drain();
  await act(async () => state.current.setJobs([job('two-out', { kind: 'video', request: clipRequest(beat) })]));
  await drain();
  await setAssets([{ id: 'two-out-1', kind: 'video', jobId: 'two-out', createdAt: 10 }]);
  await drain();
  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'two-out'),
    false,
    'its first result takes the tile away'
  );
  assert.deepEqual(state.extra({ id: 'two-out-1', jobId: 'two-out' })?.clips, [beat], 'the result keeps the clips');

  core.set(
    job('two-out', {
      kind: 'video',
      status: 'done',
      progress: 100,
      assetId: 'two-out-1',
      assetIds: ['two-out-1', 'two-out-2'],
    })
  );
  await drain();
  await drain();
  await jobHost.removeHostResults(host, ['two-out-1'], referenceStore);
  assert.deepEqual(
    state.extra({ id: 'two-out-2', jobId: 'two-out' })?.clips,
    [beat],
    'the result left keeps the clips'
  );
  await jobHost.removeHostResults(host, ['two-out-2'], referenceStore);
  assert.equal(host.runInputs.has('two-out'), false, 'none left, none kept');
});

test('when another pane deletes every result of a finished run shown on no board here, this pane lets its request go', async (context) => {
  const { api, referenceStore, state, drain } = await mountJobs(context, {
    extra: (jobs, api) => useStudioCompletedJobRequests(jobs, api),
  });
  await drain();
  const host = mediaJobHostFor(api);
  const finished = job('cross-run', {
    kind: 'video',
    status: 'done',
    progress: 100,
    assetId: 'cross-1',
    assetIds: ['cross-1', 'cross-2'],
    request: clipRequest(beat),
  });
  await act(async () => state.current.setJobs([finished]));
  await drain();
  assert.equal(state.current.jobs.length, 1, 'its results never land on the board shown');

  await jobHost.removeHostResults(host, ['cross-1'], referenceStore);
  await drain();
  assert.equal(state.current.jobs.length, 1, 'one result left keeps it');
  await jobHost.removeHostResults(host, ['cross-2'], referenceStore);
  await drain();
  assert.deepEqual(state.current.jobs, [], 'every result gone takes the run away');
  assert.equal(state.extra({ id: '', jobId: 'cross-run' }), null, 'with its request and clips');
  assert.equal(host.runInputs.has('cross-run'), false);
});

test('a cleanup of 201 results, newest first as the core answers, refuses the late start answer of a run not listed yet', async (context) => {
  const { api, referenceStore, state, drain, written } = await mountJobs(context);
  await drain();
  const host = mediaJobHostFor(api);

  // The run's start answer is still on its way, so no pane lists it; its result is the newest work, so the core names
  // it first among the ids it deleted.
  const removed = ['answer-out', ...Array.from({ length: 200 }, (_, index) => `old-${index}`)];
  await jobHost.removeHostResults(host, removed, referenceStore);
  await drain();

  await act(async () =>
    state.current.setJobs((current) => [
      job('answer-run', { status: 'done', progress: 100, assetIds: ['answer-out'], request: pictureRequest }),
      ...current,
    ])
  );
  await drain();
  await drain();
  assert.equal(written.has('asset:answer-out'), false, 'the late answer writes nothing for it');
  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'answer-run'),
    false,
    'the run leaves with its request'
  );
  assert.equal(host.deletedResults.size, 201, 'the whole batch is remembered');
});

test('deletions no run is known for, made while many runs overlap, never take the set past its bound', async (context) => {
  const { api, core, referenceStore, state, drain } = await mountJobs(context);
  await drain();
  const host = mediaJobHostFor(api);
  const running = (id) => job(id, { request: pictureRequest });
  core.set(running('overlap-0'), running('overlap-1'), running('overlap-2'));
  await act(async () => state.current.setJobs([running('overlap-0'), running('overlap-1'), running('overlap-2')]));
  await drain();

  const batchSize = 1_500;
  for (let round = 0; round < 8; round += 1) {
    // Runs keep starting and ending around the deletions, so one is always in flight or pending.
    const started = running(`overlap-${round + 3}`);
    core.set(started, job(`overlap-${round}`, { status: 'done', progress: 100, assetIds: [`overlap-${round}-out`] }));
    await act(async () => state.current.setJobs((current) => [started, ...current]));
    await drain();
    const ids = Array.from({ length: batchSize }, (_, index) => `unowned-${round}-${index}`);
    await jobHost.removeHostResults(host, ids, referenceStore);
    assert.ok(host.deletedResults.size <= jobHost.MAX_DELETED_RESULTS, `within the bound after batch ${round}`);
  }
  assert.ok(host.pendingRequests.size > 0 || state.current.jobs.some((entry) => entry.status === 'running'));
  assert.equal(host.deletedResults.size, jobHost.MAX_DELETED_RESULTS, 'full, oldest gone first');
  assert.equal(host.deletedResults.has('unowned-0-0'), false);
  assert.equal(host.deletedResults.has(`unowned-7-${batchSize - 1}`), true);
});

test('closing the last pane lets go of every kept input, a clip-only run still in flight included', async (context) => {
  const { api, core, referenceStore, setAssets, state, drain, unmount } = await mountJobs(context);
  await drain();
  const host = mediaJobHostFor(api);
  const clip = (name) => ({ ...beat, name });
  core.set(
    job('fin-done', { kind: 'video', status: 'done', progress: 100, assetIds: ['fin-done-1'] }),
    job('fin-failed', { kind: 'video', status: 'failed', error: 'quota', assetIds: ['fin-failed-1'] }),
    job('still-running', { kind: 'video' })
  );
  await drain();
  await act(async () =>
    state.current.setJobs([
      job('fin-done', {
        kind: 'video',
        status: 'done',
        progress: 100,
        assetIds: ['fin-done-1'],
        request: clipRequest(clip('a')),
      }),
      job('fin-failed', {
        kind: 'video',
        status: 'failed',
        error: 'quota',
        assetIds: ['fin-failed-1'],
        request: clipRequest(clip('b')),
      }),
      job('still-running', { kind: 'video', request: clipRequest(clip('c')) }),
    ])
  );
  await drain();
  // The running one's first result is shown; more may come.
  await setAssets([{ id: 'still-running-1', kind: 'video', jobId: 'still-running', createdAt: 10 }]);
  await drain();
  assert.deepEqual(
    jobHost.studioResultInputs(host, { id: 'fin-done-1' })?.clips,
    [clip('a')],
    'kept while the pane is open'
  );
  assert.deepEqual(jobHost.studioResultInputs(host, { id: 'fin-failed-1' })?.clips, [clip('b')]);
  assert.deepEqual(jobHost.studioResultInputs(host, { id: 'still-running-1' })?.clips, [clip('c')]);

  await unmount();
  assert.equal(host.runInputs.size, 0, 'nothing is kept, the run in flight included');
  assert.equal(host.inputsByResult.size, 0);
  assert.equal(jobHost.studioResultInputs(host, { id: 'still-running-2', jobId: 'still-running' }), null);

  // The run finishes with every pane closed: its results get nothing kept either.
  await cacheHostJobOutputs(
    host,
    'still-running',
    ['still-running-1', 'still-running-2'],
    clipRequest(clip('c')),
    referenceStore,
    true
  );
  assert.equal(host.runInputs.size, 0);
});

test('a result found through its run keeps the run inputs for Regenerate when its known sibling is deleted', async (context) => {
  withTimers(context);
  const storedAssets = [
    { id: 'sib-found', kind: 'video', jobId: 'sib-run', createdAt: 100 },
    ...Array.from({ length: 70 }, (_, index) => ({
      id: `older-${index}`,
      kind: 'video',
      jobId: `o-${index}`,
      createdAt: 90 - index,
    })),
  ];
  const { api, referenceStore, state, drain, unmount } = await mountJobs(context, {
    refreshAssetKind: async () => [],
    invokeCapability: async ({ capability, args = [] }) => {
      if (capability !== 'listMediaAssets') return { ok: true, value: undefined };
      const { limit = 60, offset = 0 } = args[0] ?? {};
      if (offset > 0) throw new Error('media store temporarily unavailable');
      return { ok: true, value: { assets: storedAssets.slice(offset, offset + limit), total: storedAssets.length } };
    },
    extra: (jobs, api) => useStudioCompletedJobRequests(jobs, api),
  });
  await drain();
  const host = mediaJobHostFor(api);
  await act(async () => state.current.setJobs([job('sib-run', { kind: 'video', request: clipRequest(beat) })]));
  await drain();
  // The run left the feed; the store search finds one result and loses the page holding the other.
  await tick(1_500);
  await drain();
  await drain();
  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'sib-run'),
    false
  );

  assert.deepEqual(
    state.extra({ id: 'sib-hidden', jobId: 'sib-run' })?.clips,
    [beat],
    'the hidden one finds them through its run'
  );
  await jobHost.removeHostResults(host, ['sib-found'], referenceStore);
  assert.deepEqual(
    state.extra({ id: 'sib-hidden', jobId: 'sib-run' })?.clips,
    [beat],
    'and keeps them once its sibling is gone'
  );

  await unmount();
  assert.equal(host.runInputs.has('sib-run'), false, 'with every pane closed they go, as before');
});

test('a result the gallery loads after a partial store search keeps the run clips once its found sibling is deleted', async (context) => {
  withTimers(context);
  const storedAssets = [
    { id: 'pair-found', kind: 'video', jobId: 'pair-run', createdAt: 100 },
    ...Array.from({ length: 70 }, (_, index) => ({
      id: `older-${index}`,
      kind: 'video',
      jobId: `o-${index}`,
      createdAt: 90 - index,
    })),
  ];
  const { api, referenceStore, setAssets, state, drain } = await mountJobs(context, {
    refreshAssetKind: async () => [],
    invokeCapability: async ({ capability, args = [] }) => {
      if (capability !== 'listMediaAssets') return { ok: true, value: undefined };
      const { limit = 60, offset = 0 } = args[0] ?? {};
      if (offset > 0) throw new Error('media store temporarily unavailable');
      return { ok: true, value: { assets: storedAssets.slice(offset, offset + limit), total: storedAssets.length } };
    },
    extra: (jobs, api) => useStudioCompletedJobRequests(jobs, api),
  });
  await drain();
  const host = mediaJobHostFor(api);
  await act(async () => state.current.setJobs([job('pair-run', { kind: 'video', request: clipRequest(beat) })]));
  await drain();
  // The swept run's store search finds A, fails on the page holding B and lets the run go.
  await tick(1_500);
  await drain();
  await drain();
  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'pair-run'),
    false,
    'the run left the list'
  );

  // The gallery loads B later; nothing has asked for its inputs yet.
  await setAssets([{ id: 'pair-loaded', kind: 'video', jobId: 'pair-run', createdAt: 99 }]);
  await drain();
  await jobHost.removeHostResults(host, ['pair-found'], referenceStore);
  await drain();
  assert.deepEqual(
    state.extra({ id: 'pair-loaded', jobId: 'pair-run' })?.clips,
    [beat],
    'Regenerate on B has its clips'
  );
});

test('results another pane loaded before a run held inputs keep its clips once one of them is deleted from that pane', async (context) => {
  withTimers(context);
  const { restore } = installTestDom(null, { html: '<!doctype html><div id="a"></div><div id="b"></div>' });
  const core = mediaCore();
  const storedAssets = [
    { id: 'shared-found', kind: 'video', jobId: 'shared-run', createdAt: 100 },
    ...Array.from({ length: 70 }, (_, index) => ({
      id: `older-${index}`,
      kind: 'video',
      jobId: `o-${index}`,
      createdAt: 90 - index,
    })),
  ];
  const api = {
    sections: core.sections,
    invokeCapability: async ({ capability, args = [] }) => {
      if (capability !== 'listMediaAssets') return { ok: true, value: undefined };
      const { limit = 60, offset = 0 } = args[0] ?? {};
      if (offset > 0) throw new Error('media store temporarily unavailable');
      return { ok: true, value: { assets: storedAssets.slice(offset, offset + limit), total: storedAssets.length } };
    },
  };
  const refreshAssetKind = async () => [];
  const setError = () => undefined;
  const paneA = { current: null, inputs: null };
  const paneB = { current: null, inputs: null };
  function Pane({ slot, assets }) {
    slot.current = useStudioMediaJobs({ active: true, api, assets, refreshAssetKind, setError });
    slot.inputs = useStudioCompletedJobRequests(slot.current.jobs, api);
    return null;
  }
  const rootA = createRoot(document.querySelector('#a'));
  const rootB = createRoot(document.querySelector('#b'));
  context.after(async () => {
    await act(async () => {
      rootA.unmount();
      rootB.unmount();
    });
    restore();
  });
  const drain = () => act(async () => new Promise((resolve) => setImmediate(resolve)));
  const loadedInB = [
    { id: 'shared-found', kind: 'video', jobId: 'shared-run', createdAt: 100 },
    { id: 'shared-hidden', kind: 'video', jobId: 'shared-run', createdAt: 99 },
  ];
  await act(async () => rootA.render(React.createElement(Pane, { slot: paneA, assets: [] })));
  // Pane B has both results loaded before the run holds any inputs.
  await act(async () => rootB.render(React.createElement(Pane, { slot: paneB, assets: loadedInB })));
  await drain();
  const host = mediaJobHostFor(api);
  assert.equal(host.runInputs.has('shared-run'), false, 'no inputs yet');

  // Pane A lists the run; it was swept, and the store search finds one result and fails on the other's page.
  await act(async () => paneA.current.setJobs([job('shared-run', { kind: 'video', request: clipRequest(beat) })]));
  await drain();
  await tick(1_500);
  await drain();
  await drain();
  assert.equal(
    paneA.current.jobs.some((entry) => entry.id === 'shared-run'),
    false,
    'the run left pane A'
  );

  // Pane B deletes the found result; the host learns of it before B's gallery drops it.
  await jobHost.removeHostResults(host, ['shared-found'], undefined);
  await drain();
  assert.deepEqual(
    paneB.inputs({ id: 'shared-hidden', jobId: 'shared-run' })?.clips,
    [beat],
    'Regenerate on the sibling has its clips'
  );
});

test('a run whose first result already appeared in the gallery still writes references and mask for every output on done', async (context) => {
  const { core, referenceStore, setAssets, state, drain } = await mountJobs(context);
  await drain();

  const request = {
    lane: 'gemini',
    kind: 'image',
    model: 'm',
    prompt: 'two outputs',
    options: {},
    references: [{ base64: 'REF-PARTIAL', mime: 'image/png', url: 'data:image/png;base64,REF-PARTIAL' }],
    edit: { mode: 'inpaint', mask: 'data:image/png;base64,MASK-PARTIAL' },
  };
  core.set(job('partial-1', { status: 'running' }));
  await act(async () => state.current.setJobs([job('partial-1', { request })]));
  await drain();

  await setAssets([{ id: 'partial-out-1', kind: 'image', jobId: 'partial-1', createdAt: 10 }]);
  await drain();
  assert.equal((await readStudioAssetReferences('partial-out-1', referenceStore)).length, 1);
  assert.equal(await readStudioAssetMask('partial-out-1', referenceStore), 'data:image/png;base64,MASK-PARTIAL');

  core.set(
    job('partial-1', {
      status: 'done',
      progress: 100,
      assetId: 'partial-out-1',
      assetIds: ['partial-out-1', 'partial-out-2'],
    })
  );
  await drain();
  await drain();

  assert.equal((await readStudioAssetReferences('partial-out-1', referenceStore)).length, 1);
  assert.equal((await readStudioAssetReferences('partial-out-2', referenceStore)).length, 1);
  assert.equal(await readStudioAssetMask('partial-out-1', referenceStore), 'data:image/png;base64,MASK-PARTIAL');
  assert.equal(await readStudioAssetMask('partial-out-2', referenceStore), 'data:image/png;base64,MASK-PARTIAL');
});

test('with every Studio pane closed, a run finished and swept before reconnect still has its references and mask written from the store', async (context) => {
  const { restore } = installTestDom(null, { html: '<!doctype html><main></main>' });
  const core = mediaCore();
  const written = new Map();
  const referenceStore = {
    read: async (key) => written.get(key),
    write: async (key, value) => void written.set(key, value),
    remove: async (key) => void written.delete(key),
  };
  let storedAssets = [];
  const api = {
    sections: core.sections,
    invokeCapability: async ({ capability }) => ({
      ok: true,
      value: capability === 'listMediaAssets' ? { assets: storedAssets, total: storedAssets.length } : undefined,
    }),
  };
  const state = { current: null };
  const noopRefresh = async () => [];
  const noopError = () => undefined;
  function Pane() {
    state.current = useStudioMediaJobs({
      active: true,
      api,
      assets: [],
      referenceStore,
      refreshAssetKind: noopRefresh,
      setError: noopError,
    });
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  context.after(async () => {
    await act(async () => root.unmount());
    restore();
  });
  const drain = () => act(async () => new Promise((resolve) => setImmediate(resolve)));

  await act(async () => root.render(React.createElement(Pane)));
  await drain();

  const request = {
    lane: 'gemini',
    kind: 'image',
    model: 'm',
    prompt: 'headless swept',
    options: {},
    references: [{ base64: 'REF-HS', mime: 'image/png', url: 'data:image/png;base64,REF-HS' }],
    edit: { mode: 'inpaint', mask: 'data:image/png;base64,MASK-HS' },
  };
  core.set(job('headless-swept', { status: 'running', startedAt: 100 }));
  await act(async () => state.current.setJobs([job('headless-swept', { request, startedAt: 100 })]));
  await drain();

  await act(async () => root.unmount());
  await drain();

  // Window disconnects while the run finishes, saves its results and is swept from the feed.
  core.setStatus('reconnecting');
  await drain();
  storedAssets = [
    { id: 'hs-out-1', kind: 'image', jobId: 'headless-swept', createdAt: 150 },
    { id: 'hs-out-2', kind: 'image', jobId: 'headless-swept', createdAt: 151 },
  ];

  // Window reconnects to a core that no longer holds the swept run.
  core.emitReplace([]);
  core.setStatus('ready');
  core.emitReset(MEDIA_JOBS_FEED_ID);
  core.emitSnapshot(MEDIA_JOBS_FEED_ID);
  await drain();
  await drain();

  assert.equal((await readStudioAssetReferences('hs-out-1', referenceStore)).length, 1);
  assert.equal((await readStudioAssetReferences('hs-out-2', referenceStore)).length, 1);
  assert.equal(await readStudioAssetMask('hs-out-1', referenceStore), 'data:image/png;base64,MASK-HS');
  assert.equal(await readStudioAssetMask('hs-out-2', referenceStore), 'data:image/png;base64,MASK-HS');
  assert.ok(
    core.feedCalls.some((c) => c.method === 'feed/unsubscribe' && c.params.feedId === MEDIA_JOBS_FEED_ID),
    'watcher releases media:jobs once the swept run settles'
  );
});

test('on a core without media:jobs, a run whose own feed goes absent before the reconnect probe answers still has its references and mask written from the store', async (context) => {
  let storedAssets = [];
  const { core, referenceStore, state, drain, unmount } = await mountJobs(context, {
    refuse: [MEDIA_JOBS_FEED_ID],
    invokeCapability: async ({ capability }) => ({
      ok: true,
      value: capability === 'listMediaAssets' ? { assets: storedAssets, total: storedAssets.length } : undefined,
    }),
  });
  await drain();
  const request = {
    lane: 'gemini',
    kind: 'image',
    model: 'm',
    prompt: 'older core swept',
    options: {},
    references: [{ base64: 'REF-OC', mime: 'image/png', url: 'data:image/png;base64,REF-OC' }],
    edit: { mode: 'inpaint', mask: 'data:image/png;base64,MASK-OC' },
  };
  core.set(job('older-swept', { status: 'running', startedAt: 100 }));
  await act(async () => state.current.setJobs([job('older-swept', { request, startedAt: 100 })]));
  await drain();
  await unmount();
  await drain();

  core.setStatus('reconnecting');
  await drain();
  storedAssets = [
    { id: 'oc-out-1', kind: 'image', jobId: 'older-swept', createdAt: 150 },
    { id: 'oc-out-2', kind: 'image', jobId: 'older-swept', createdAt: 151 },
  ];
  // On reconnect the run's own feed answers absent while the probe of media:jobs is still on its way.
  core.setStatus('ready');
  core.emitAbsent('media:older-swept', 'older-swept');
  await drain();
  await drain();

  for (const id of ['oc-out-1', 'oc-out-2']) {
    assert.equal((await readStudioAssetReferences(id, referenceStore)).length, 1);
    assert.equal(await readStudioAssetMask(id, referenceStore), 'data:image/png;base64,MASK-OC');
  }
});

test('a run that left the feed stays running when the store read fails, finds results past 300 newer works, and is lost only after a whole read to its start', async (context) => {
  withTimers(context);
  const newer = Array.from({ length: 320 }, (_, index) => ({
    id: `newer-${index}`,
    kind: 'image',
    jobId: `other-${index}`,
    createdAt: 2_000 - index,
  }));
  const older = Array.from({ length: 60 }, (_, index) => ({
    id: `older-${index}`,
    kind: 'image',
    jobId: `old-${index}`,
    createdAt: 500 - index,
  }));
  const storedAssets = [...newer, { id: 'asset-deep', kind: 'image', jobId: 'deep-1', createdAt: 1_050 }, ...older];
  let storeFails = true;
  const { core, referenceStore, refreshed, state, drain } = await mountJobs(context, {
    invokeCapability: async ({ capability, args = [] }) => {
      if (capability !== 'listMediaAssets') return { ok: true, value: undefined };
      if (storeFails) throw new Error('media store temporarily unavailable');
      const { limit = 60, offset = 0 } = args[0] ?? {};
      return {
        ok: true,
        value: { assets: storedAssets.slice(offset, offset + limit), total: storedAssets.length },
      };
    },
  });
  await drain();

  const request = {
    lane: 'gemini',
    kind: 'image',
    model: 'm',
    prompt: 'deep result',
    options: {},
    references: [{ base64: 'REF-DEEP', mime: 'image/png', url: 'data:image/png;base64,REF-DEEP' }],
    edit: { mode: 'inpaint', mask: 'data:image/png;base64,MASK-DEEP' },
  };
  await act(async () =>
    state.current.setJobs([job('deep-1', { startedAt: 1_000, request }), job('missing-1', { startedAt: 1_500 })])
  );
  await drain();

  await tick(1_500);
  await drain();
  await drain();
  assert.deepEqual(
    state.current.jobs.map(({ id, status }) => [id, status]),
    [
      ['deep-1', 'running'],
      ['missing-1', 'running'],
    ],
    'a failed store search leaves runs as they are'
  );

  storeFails = false;
  core.set(job('unrelated-1', { status: 'running' }));
  await drain();
  await tick(1_500);
  await drain();
  await drain();

  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'deep-1'),
    false,
    'a result behind 320 newer works is found instead of losing the run'
  );
  assert.equal((await readStudioAssetReferences('asset-deep', referenceStore)).length, 1);
  assert.equal(await readStudioAssetMask('asset-deep', referenceStore), 'data:image/png;base64,MASK-DEEP');
  assert.deepEqual(refreshed, ['image']);
  const missing = state.current.jobs.find((entry) => entry.id === 'missing-1');
  assert.equal(missing?.status, 'failed');
  assert.match(missing?.error ?? '', /Interrupted by restart\./);
});

test('a loss check outdated by a reset neither loses the run nor clears a newer check of the same run', async (context) => {
  withTimers(context);
  const pendingReads = [];
  const { core, refreshed, state, drain } = await mountJobs(context, {
    invokeCapability: async ({ capability }) => {
      if (capability !== 'listMediaAssets') return { ok: true, value: undefined };
      return await new Promise((resolve) => {
        pendingReads.push(resolve);
      });
    },
  });
  await drain();

  await act(async () => state.current.setJobs([job('race-1', { startedAt: 100 })]));
  await drain();
  await tick(1_500);
  await drain();
  assert.equal(pendingReads.length, 1, 'first loss check is in flight');

  core.emitReset(MEDIA_JOBS_FEED_ID);
  core.emitSnapshot(MEDIA_JOBS_FEED_ID);
  await drain();
  await tick(1_500);
  await drain();
  assert.equal(pendingReads.length, 2, 'reset started a newer loss check');

  // The outdated check finishes empty: it must neither mark the run lost nor clear the newer check.
  pendingReads[0]({ ok: true, value: { assets: [], total: 0 } });
  await drain();
  await drain();
  assert.equal(
    state.current.jobs.find((entry) => entry.id === 'race-1')?.status,
    'running',
    'outdated loss check does not lose the run'
  );

  // Feed activity while the newer check is still in flight must not launch a third check.
  core.set(job('other-1', { progress: 5 }));
  await drain();
  await tick(1_500);
  await drain();
  assert.equal(pendingReads.length, 2, 'outdated check did not clear the newer check');

  pendingReads[1]({
    ok: true,
    value: { assets: [{ id: 'race-asset-1', kind: 'image', jobId: 'race-1', createdAt: 120 }], total: 1 },
  });
  await drain();
  await drain();
  assert.equal(
    state.current.jobs.some((entry) => entry.id === 'race-1'),
    false,
    'newer check resolves the run cleanly once its saved result is found'
  );
  assert.deepEqual(refreshed, ['image']);
});

test('the mediaJobs feed carries errorCode from core jobs into StudioMediaJob on update, adoption, and duplicate merge', async (context) => {
  const { core, state, drain } = await mountJobs(context);
  await drain();

  const request = {
    lane: 'dreamina',
    kind: 'video',
    model: 'edit:promote',
    prompt: 'Draft clip',
    options: { resolution: '1080p' },
    references: [],
  };

  // 1. Locally started job transitions to failed with errorCode from the core snapshot while keeping request.
  await act(async () =>
    state.current.setJobs([
      { ...job('local-limit', { kind: 'video', lane: 'dreamina', model: 'edit:promote', errorCode: null }), request },
    ])
  );
  await drain();
  core.set(
    job('local-limit', {
      status: 'failed',
      kind: 'video',
      lane: 'dreamina',
      model: 'edit:promote',
      error:
        'This promotion costs up to 455 credits, above the limit of 100 credits per generation. Nothing was spent. Raise the limit in Extensions → Connectors → Dreamina.',
      errorCode: 'MEDIA_CREDIT_LIMIT',
    })
  );
  await drain();
  const localFailed = state.current.jobs.find((entry) => entry.id === 'local-limit');
  assert.equal(localFailed?.status, 'failed');
  assert.equal(localFailed?.errorCode, 'MEDIA_CREDIT_LIMIT');
  assert.deepEqual(localFailed?.request, request);

  // 2. Live external failure adopted directly carries its errorCode; missing/blank errorCode normalizes to null.
  core.set(
    job('ext-limit', {
      status: 'failed',
      lane: 'dreamina',
      error: 'over limit',
      errorCode: 'MEDIA_CREDIT_LIMIT',
    }),
    job('ext-plain', {
      status: 'failed',
      error: 'upstream failure',
      errorCode: '   ',
    })
  );
  await drain();
  assert.equal(state.current.jobs.find((entry) => entry.id === 'ext-limit')?.errorCode, 'MEDIA_CREDIT_LIMIT');
  assert.equal(state.current.jobs.find((entry) => entry.id === 'ext-plain')?.errorCode, null);

  // 3. Fast failure pushed before startMediaJob calls setJobs keeps errorCode and attaches request on merge.
  core.set(
    job('race-limit', {
      status: 'failed',
      kind: 'video',
      lane: 'dreamina',
      model: 'edit:promote',
      error: 'over limit',
      errorCode: 'MEDIA_CREDIT_LIMIT',
    })
  );
  await drain();
  await act(async () =>
    state.current.setJobs((current) => [
      { ...job('race-limit', { status: 'running', progress: 0, errorCode: null }), request },
      ...current,
    ])
  );
  const merged = state.current.jobs.find((entry) => entry.id === 'race-limit');
  assert.equal(merged?.status, 'failed');
  assert.equal(merged?.errorCode, 'MEDIA_CREDIT_LIMIT');
  assert.deepEqual(merged?.request, request);
});

test('a dismissed recovered failed tile stays dismissed across Studio reopen and window reload', async (context) => {
  const recoveredJob = job('rec-lost-1', {
    status: 'failed',
    recovered: true,
    lane: 'dreamina',
    error: 'This generation was already charged on Dreamina before the restart.',
    errorCode: 'MEDIA_ALREADY_SUBMITTED',
  });
  const { core, state, drain, unmount } = await mountJobs(context, {
    initial: [recoveredJob],
  });
  await drain();

  assert.deepEqual(
    state.current.jobs.map((entry) => entry.id),
    ['rec-lost-1'],
    'recovered failed job from the initial snapshot is shown before dismissal'
  );

  await act(async () => state.current.setJobs((current) => current.filter((entry) => entry.id !== 'rec-lost-1')));
  await drain();
  assert.deepEqual(state.current.jobs, [], 'dismissing removes the recovered tile');

  const dismissedKey = catalogStorageKey('mixdog.studio-dismissed-jobs');
  const persisted = window.localStorage.getItem(dismissedKey);
  assert.ok(persisted?.includes('rec-lost-1'), 'dismissed id is persisted in localStorage');

  // Reopen Studio in the same window (unmount + remount against the same core still holding rec-lost-1).
  await unmount();
  const reopenedState = { current: null };
  const stableAssets = [];
  const noopRefresh = async () => [];
  const noopError = () => undefined;
  const reopenApi = {
    sections: core.sections,
    invokeCapability: async () => ({ ok: true, value: { assets: [], total: 0 } }),
  };
  function ReopenedPane() {
    reopenedState.current = useStudioMediaJobs({
      active: true,
      api: reopenApi,
      assets: stableAssets,
      refreshAssetKind: noopRefresh,
      setError: noopError,
    });
    return null;
  }
  const reopenHost = document.createElement('div');
  document.body.append(reopenHost);
  const reopenRoot = createRoot(reopenHost);
  await act(async () => reopenRoot.render(React.createElement(ReopenedPane)));
  await drain();
  assert.deepEqual(reopenedState.current.jobs, [], 'dismissed recovered tile does not reappear on Studio reopen');
  await act(async () => reopenRoot.unmount());
  reopenHost.remove();

  // Window reload: new DOM initialized with the persisted localStorage, core holds dismissed rec-lost-1 plus a fresh rec-lost-2.
  const freshRecoveredJob = job('rec-lost-2', {
    status: 'failed',
    recovered: true,
    lane: 'dreamina',
    error: 'Another generation was already charged on Dreamina before the restart.',
    errorCode: 'MEDIA_ALREADY_SUBMITTED',
  });
  const { restore: restoreReload } = installTestDom(null, { html: '<!doctype html><main></main>' });
  const reloadRoot = createRoot(document.querySelector('main'));
  try {
    window.localStorage.setItem(catalogStorageKey('mixdog.studio-dismissed-jobs'), persisted);
    const reloadedCore = mediaCore({ initial: [recoveredJob, freshRecoveredJob] });
    const reloadedState = { current: null };
    const reloadApi = {
      sections: reloadedCore.sections,
      invokeCapability: async () => ({ ok: true, value: { assets: [], total: 0 } }),
    };
    function ReloadedPane() {
      reloadedState.current = useStudioMediaJobs({
        active: true,
        api: reloadApi,
        assets: stableAssets,
        refreshAssetKind: noopRefresh,
        setError: noopError,
      });
      return null;
    }
    const drainReload = () => act(async () => new Promise((resolve) => setImmediate(resolve)));
    await act(async () => reloadRoot.render(React.createElement(ReloadedPane)));
    await drainReload();
    assert.deepEqual(
      reloadedState.current.jobs.map((entry) => entry.id),
      ['rec-lost-2'],
      'reloaded window keeps rec-lost-1 dismissed while still showing a new recovered failure'
    );
  } finally {
    await act(async () => reloadRoot.unmount());
    restoreReload();
  }
});

test('a dismissed recovered failure is not evicted by 200+ ordinary job removals and stale entries are pruned on snapshot', async (context) => {
  const keptRecovered = job('rec-keep-1', {
    status: 'failed',
    recovered: true,
    lane: 'dreamina',
    error: 'Already charged before restart.',
    errorCode: 'MEDIA_ALREADY_SUBMITTED',
  });
  const sweptRecovered = job('rec-swept-1', {
    status: 'failed',
    recovered: true,
    lane: 'dreamina',
    error: 'Older recovered failure that the core will later sweep.',
    errorCode: 'MEDIA_ALREADY_SUBMITTED',
  });
  const { core, state, drain, unmount } = await mountJobs(context, {
    initial: [keptRecovered, sweptRecovered],
  });
  await drain();

  await act(async () => state.current.setJobs([]));
  await drain();

  // Simulate 220 ordinary cancellations and non-recovered failure dismissals.
  for (let index = 0; index < 220; index += 1) {
    const ordinary = job(`ordinary-${index}`, {
      status: index % 3 === 0 ? 'failed' : index % 2 === 0 ? 'queued' : 'running',
      error: index % 3 === 0 ? 'transient failure' : null,
    });
    await act(async () => state.current.setJobs([ordinary]));
    await act(async () => state.current.setJobs([]));
  }
  await drain();

  const dismissedKey = catalogStorageKey('mixdog.studio-dismissed-jobs');
  const storedAfterOrdinaries = JSON.parse(window.localStorage.getItem(dismissedKey) || '[]');
  assert.ok(storedAfterOrdinaries.includes('rec-keep-1'), 'dismissed recovered failure survives 220 ordinary removals');
  assert.ok(
    !storedAfterOrdinaries.some((id) => id.startsWith('ordinary-')),
    'ordinary canceled or non-recovered jobs are not persisted in dismissed storage'
  );

  // Core sweeps rec-swept-1 while still holding rec-keep-1; reopening Studio keeps rec-keep-1 hidden and prunes rec-swept-1.
  core.remove('rec-swept-1');
  await unmount();
  const reopenedState = { current: null };
  const stableAssets = [];
  const noopRefresh = async () => [];
  const noopError = () => undefined;
  const reopenApi = {
    sections: core.sections,
    invokeCapability: async () => ({ ok: true, value: { assets: [], total: 0 } }),
  };
  function ReopenedPane() {
    reopenedState.current = useStudioMediaJobs({
      active: true,
      api: reopenApi,
      assets: stableAssets,
      refreshAssetKind: noopRefresh,
      setError: noopError,
    });
    return null;
  }
  const reopenHost = document.createElement('div');
  document.body.append(reopenHost);
  const reopenRoot = createRoot(reopenHost);
  try {
    await act(async () => reopenRoot.render(React.createElement(ReopenedPane)));
    await drain();
    assert.deepEqual(
      reopenedState.current.jobs,
      [],
      'rec-keep-1 stays hidden after reopen despite 220 ordinary removals'
    );
    const pruned = JSON.parse(window.localStorage.getItem(dismissedKey) || '[]');
    assert.deepEqual(
      pruned,
      ['rec-keep-1'],
      'full snapshot prunes swept recovered IDs while keeping live dismissed IDs'
    );
  } finally {
    await act(async () => reopenRoot.unmount());
    reopenHost.remove();
  }
});

test('dismissed recovered job persistence is scoped per remote host so another device snapshot cannot erase it', async () => {
  const { readDismissedStudioJobs, updateDismissedStudioJobs, pruneDismissedStudioJobs } = await import(
    './studio-dismissed-jobs.ts'
  );
  const previousWindow = globalThis.window;
  const storage = new Map();
  const fakeLocalStorage = {
    getItem: (key) => (storage.has(key) ? storage.get(key) : null),
    setItem: (key, value) => storage.set(key, String(value)),
    removeItem: (key) => storage.delete(key),
  };
  let pathname = '/d/host-a';
  globalThis.window = {
    localStorage: fakeLocalStorage,
    location: {
      protocol: 'https:',
      origin: 'https://relay.example',
      hostname: 'relay.example',
      get pathname() {
        return pathname;
      },
    },
  };
  try {
    updateDismissedStudioJobs(['rec-host-a']);
    assert.deepEqual([...readDismissedStudioJobs()], ['rec-host-a']);

    // Switching to another host on the same relay origin must not see or prune host-a's dismissal.
    pathname = '/d/host-b';
    assert.deepEqual([...readDismissedStudioJobs()], []);
    pruneDismissedStudioJobs(new Set(['rec-host-b']));

    pathname = '/d/host-a';
    assert.deepEqual([...readDismissedStudioJobs()], ['rec-host-a'], 'host-b snapshot must not erase host-a dismissal');
  } finally {
    globalThis.window = previousWindow;
  }
});
