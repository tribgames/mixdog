import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { _runIdleReclaimForTest } from './idle-reclaim.ts';
import { enforceRendererCacheBudget, totalBudgetedChars } from './renderer-cache-budget.ts';
import { SurfaceActiveContext } from './surface-activity.ts';
import {
  adoptLastTurnReview,
  completionDigest,
  nextLastTurnRequest,
  purgeSessionChanges,
  readSessionChangesSource,
  setSessionChangesSource,
  useSessionChangePatches,
  useSessionChanges,
  useSessionChangesSettled,
  useSessionChangesSource,
} from './session-changes-store.ts';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import {
  fetchSessionDiff,
  fetchSessionDiffFilePatch,
  peekSessionDiff,
  SESSION_DIFF_CACHE_MAX_CHARS,
} from './session-diff-cache.ts';

const h = React.createElement;
const SOURCE_KEY = 'mixdog.session-changes-source.v1';

function mount(t, desktop) {
  const view = installTestDom(t, { expose: ['navigator', 'HTMLElement', 'Node', 'Event'], rootId: 'root' });
  view.window.mixdogDesktop = desktop;
  const settle = (ms = 0) =>
    act(async () => {
      if (ms) t.mock.timers.tick(ms);
      for (let index = 0; index < 8; index += 1) await Promise.resolve();
    });
  return { ...view, settle };
}

/** Renders one hook per probe and records its latest state by name. */
function probes(states) {
  return function Probe({ name, ...props }) {
    states[name] = useSessionChanges(props);
    return null;
  };
}

const reviewFile = (path, additions = 1, deletions = 0, untracked = false) => ({
  path,
  status: untracked ? '??' : 'M',
  additions,
  deletions,
  untracked,
});

test('the source preference persists in localStorage, defaults to uncommitted and ignores junk', async (t) => {
  const view = mount(t, {});
  const seen = [];
  function SourceProbe() {
    seen.push(useSessionChangesSource());
    return null;
  }
  assert.equal(readSessionChangesSource(), 'uncommitted');
  view.window.localStorage.setItem(SOURCE_KEY, 'sideways');
  assert.equal(readSessionChangesSource(), 'uncommitted');
  await act(async () => view.root.render(h(SourceProbe)));
  await act(async () => setSessionChangesSource('staged'));
  assert.equal(view.window.localStorage.getItem(SOURCE_KEY), 'staged');
  assert.equal(seen.at(-1), 'staged', 'every reader follows the global choice');
  // A later window (or reload) reads the stored choice.
  assert.equal(readSessionChangesSource(), 'staged');
});

const switchStatus = {
  repository: true,
  root: 'C:/switch',
  files: [
    {
      path: 'staged.ts',
      index: 'M',
      worktree: ' ',
      untracked: false,
      stagedAdditions: 2,
      stagedDeletions: 1,
      unstagedAdditions: 0,
      unstagedDeletions: 0,
    },
    {
      path: 'both.ts',
      index: 'A',
      worktree: 'M',
      untracked: false,
      stagedAdditions: 5,
      stagedDeletions: 0,
      unstagedAdditions: 1,
      unstagedDeletions: 1,
    },
    {
      path: 'new.ts',
      index: '?',
      worktree: '?',
      untracked: true,
      stagedAdditions: 0,
      stagedDeletions: 0,
      unstagedAdditions: 3,
      unstagedDeletions: 0,
    },
  ],
};

async function readSource(t, source) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const cwd = `C:/switch-${source}`;
  const calls = [];
  const view = mount(t, {
    gitReview: async (_cwd, reviewSource) => {
      calls.push(['review', reviewSource]);
      return {
        repository: true,
        root: cwd,
        base: reviewSource === 'branch' ? 'origin/main' : 'HEAD',
        files: [reviewFile(`${reviewSource}.ts`)],
      };
    },
    gitStatus: async (_cwd, options) => {
      calls.push(['status', options?.skipLineStats ? 'skip' : 'lines']);
      return switchStatus;
    },
    invokeCapability: async (request) => {
      // The agent catalog is the core's `agents` section; the test host serves its first read through this capability.
      if (request.capability === 'listAgents') return { value: [] };
      calls.push(['capability', request.capability, request.sessionId]);
      if (request.capability === 'getSessionReviewDiff') {
        return {
          value: {
            supported: true,
            authoritative: true,
            files: [
              { path: 'turn.ts', status: 'M', additions: 4, deletions: 2 },
              { path: 'earlier.ts', status: 'A', additions: 7, deletions: 0 },
            ],
            patch: '',
          },
        };
      }
      return {
        value: {
          supported: true,
          authoritative: true,
          files: [{ path: 'turn.ts', status: 'M', additions: 4, deletions: 2 }],
          patch: '',
          historyTurns: 3,
        },
      };
    },
  });
  setSessionChangesSource(source);
  const states = {};
  const Probe = probes(states);
  await act(async () => view.root.render(h(Probe, { name: 'a', cwd, sessionId: 's1', active: true })));
  await view.settle();
  return { calls, view, states, state: states.a };
}

const rowFacts = (rows) => rows.map((row) => [row.path, row.status, row.additions, row.deletions]);

test('the uncommitted source reads the review against HEAD', async (t) => {
  const { calls, state } = await readSource(t, 'uncommitted');
  assert.deepEqual(calls, [['review', 'uncommitted']]);
  assert.equal(state.repository, true);
  assert.equal(state.base, 'HEAD');
  assert.deepEqual(
    state.rows.map((row) => row.path),
    ['uncommitted.ts']
  );
});

test('the branch source reads the review against the branch base', async (t) => {
  const { calls, state } = await readSource(t, 'branch');
  assert.deepEqual(calls, [['review', 'branch']]);
  assert.equal(state.base, 'origin/main');
});

test('the staged source lists the index changes with their staged counts', async (t) => {
  const { calls, state } = await readSource(t, 'staged');
  assert.deepEqual(calls, [['status', 'lines']]);
  assert.deepEqual(rowFacts(state.rows), [
    ['staged.ts', 'M', 2, 1],
    ['both.ts', 'A', 5, 0],
  ]);
});

test('the unstaged source lists the worktree changes, untracked files as added', async (t) => {
  const { state } = await readSource(t, 'unstaged');
  assert.deepEqual(rowFacts(state.rows), [
    ['both.ts', 'M', 1, 1],
    ['new.ts', 'A', 3, 0],
  ]);
});

test('the last-turn source reads the turn review after validating the repository', async (t) => {
  const { calls, state } = await readSource(t, 'last-turn');
  assert.deepEqual(calls, [
    ['status', 'skip'],
    ['capability', 'getTurnReviewDiff', 's1'],
  ]);
  assert.deepEqual(
    state.rows.map((row) => row.path),
    ['turn.ts']
  );
  assert.equal(state.summary.additions, 4);
});

test('switching the source in place on one mounted hook reads each source in turn', async (t) => {
  const { calls, view, states } = await readSource(t, 'uncommitted');
  assert.deepEqual(calls, [['review', 'uncommitted']]);
  assert.equal(states.a.repository, true);
  assert.equal(states.a.base, 'HEAD');
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['uncommitted.ts']
  );
  const switchTo = async (source) => {
    calls.length = 0;
    await act(async () => states.a.setSource(source));
    await view.settle();
  };

  await switchTo('branch');
  assert.deepEqual(calls, [['review', 'branch']]);
  assert.equal(states.a.base, 'origin/main');

  await switchTo('staged');
  assert.deepEqual(calls, [['status', 'lines']]);
  assert.deepEqual(rowFacts(states.a.rows), [
    ['staged.ts', 'M', 2, 1],
    ['both.ts', 'A', 5, 0],
  ]);

  await switchTo('unstaged');
  assert.deepEqual(rowFacts(states.a.rows), [
    ['both.ts', 'M', 1, 1],
    ['new.ts', 'A', 3, 0],
  ]);

  await switchTo('last-turn');
  assert.deepEqual(calls, [
    ['status', 'skip'],
    ['capability', 'getTurnReviewDiff', 's1'],
  ]);
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['turn.ts']
  );
  assert.equal(states.a.summary.additions, 4);

  await switchTo('session');
  assert.deepEqual(
    calls.filter((call) => call[0] === 'capability'),
    [['capability', 'getSessionReviewDiff', 's1']]
  );
  assert.equal(states.a.repository, true);
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['turn.ts', 'earlier.ts']
  );
  assert.equal(states.a.summary.additions, 11);
});

test('the session source reads the runtime session review of a Git root', async (t) => {
  const { calls, state } = await readSource(t, 'session');
  assert.deepEqual(
    calls.filter((call) => call[0] === 'capability'),
    [['capability', 'getSessionReviewDiff', 's1']]
  );
  assert.equal(state.repository, true);
  assert.deepEqual(
    state.rows.map((row) => row.path),
    ['turn.ts', 'earlier.ts']
  );
  assert.equal(state.summary.additions, 11);
});
const sessionPatch = (path, line) =>
  `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-x\n+${line}\n`;
const sessionFile = (path) => ({ path, status: 'M', additions: 1, deletions: 1 });

/** A Git root whose session review answers from `answer()` (gated when it returns a promise). */
function mountSessionSource(t, answer) {
  const view = mount(t, {
    gitStatus: async (cwd) => ({ repository: true, root: cwd, files: [] }),
    invokeCapability: async (request) => {
      if (request.capability !== 'getSessionReviewDiff') return { value: null };
      return { value: { supported: true, authoritative: true, ...(await answer()) } };
    },
  });
  view.window.localStorage.setItem(SOURCE_KEY, 'session');
  return view;
}

test('the session source re-reads after a history mutation that lands during a running read', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const { bumpTurnChangesEpoch } = await import('./turn-changes-model.ts');
  let cleared = false;
  const gate = Promise.withResolvers();
  const view = mountSessionSource(t, async () => {
    const before = cleared;
    await gate.promise;
    return before ? { files: [], patch: '' } : { files: [sessionFile('a.ts')], patch: sessionPatch('a.ts', 'y') };
  });
  const states = {};
  const Probe = probes(states);
  await act(async () =>
    view.root.render(h(Probe, { name: 'a', cwd: 'C:/history', sessionId: 's-history', active: true }))
  );
  await view.settle();
  // Delete history lands while the first read (of the old state) still runs.
  cleared = true;
  await act(async () => bumpTurnChangesEpoch('s-history'));
  gate.resolve();
  await view.settle(200);
  await view.settle(200);
  assert.deepEqual(states.a.rows, [], 'the read after the mutation answers');
});

test('a session-source read still running for the previous cwd never answers the new one', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const first = Promise.withResolvers();
  let calls = 0;
  const view = mountSessionSource(t, async () => {
    calls += 1;
    if (calls === 1) {
      await first.promise;
      return { files: [sessionFile('old.ts')], patch: sessionPatch('old.ts', 'y') };
    }
    return { files: [sessionFile('new.ts')], patch: sessionPatch('new.ts', 'y') };
  });
  const states = {};
  const Probe = probes(states);
  const render = (cwd) =>
    act(async () => view.root.render(h(Probe, { name: 'a', cwd, sessionId: 's-ws', active: true })));
  await render('C:/ws/one');
  await view.settle();
  await render('C:/ws/two');
  await view.settle(200);
  first.resolve();
  await view.settle(200);
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['new.ts']
  );
  assert.equal(states.a.root, 'C:/ws/two');
});

test('a last-turn review-bar parse cannot overwrite a newer scheduler answer', async (t) => {
  const cwd = 'C:/turn-publication';
  const sessionId = 'turn-publication';
  let path = 'initial.ts';
  const view = mount(t, {
    gitStatus: async () => ({ repository: true, root: cwd, files: [] }),
    invokeCapability: async () => ({
      value: { supported: true, authoritative: true, files: [reviewFile(path)], patch: '' },
    }),
  });
  setSessionChangesSource('last-turn');
  const states = {};
  const Probe = probes(states);
  await act(async () => view.root.render(h(Probe, { name: 'a', cwd, sessionId, active: true })));
  await view.settle();
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['initial.ts']
  );
  await act(async () => {
    const delayed = nextLastTurnRequest();
    const older = adoptLastTurnReview(
      sessionId,
      {
        files: [reviewFile('older.ts')],
        leadPatch: sessionPatch('older.ts', 'x'.repeat(128 * 1024)),
      },
      nextLastTurnRequest()
    );
    path = 'fresh.ts';
    await states.a.refresh();
    await adoptLastTurnReview(sessionId, { files: [reviewFile('delayed.ts')], leadPatch: null }, delayed);
    await older;
  });
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['fresh.ts']
  );
});

test('workspace validation reveals the newest pending bar rows only for that workspace generation', async (t) => {
  const gate = Promise.withResolvers();
  const abandoned = Promise.withResolvers();
  const sessionId = 'turn-switch';
  let path = 'old.ts';
  const view = mount(t, {
    gitStatus: async (cwd) => {
      if (cwd === 'C:/new') await gate.promise;
      if (cwd === 'C:/abandoned') await abandoned.promise;
      return { repository: true, root: cwd, files: [] };
    },
    invokeCapability: async () => ({
      value: { supported: true, authoritative: true, files: [reviewFile(path)], patch: '' },
    }),
  });
  setSessionChangesSource('last-turn');
  const states = {};
  const Probe = probes(states);
  const render = (cwd) => act(async () => view.root.render(h(Probe, { name: 'a', cwd, sessionId, active: true })));
  await render('C:/old');
  await view.settle();
  assert.equal(states.a.rows[0].path, 'old.ts');
  await render('C:/abandoned');
  const oldTicket = nextLastTurnRequest();
  await adoptLastTurnReview(sessionId, { files: [reviewFile('abandoned.ts')], leadPatch: null }, oldTicket);
  path = 'new.ts';
  await render('C:/new');
  const delayed = nextLastTurnRequest();
  await act(async () => {
    await adoptLastTurnReview(sessionId, { files: [reviewFile('bar.ts')], leadPatch: null }, nextLastTurnRequest());
    await adoptLastTurnReview(sessionId, { files: [reviewFile('delayed.ts')], leadPatch: null }, delayed);
    abandoned.resolve();
  });
  assert.equal(states.a.ready, false);
  gate.resolve();
  await view.settle();
  assert.equal(states.a.root, 'C:/new');
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['bar.ts']
  );
});

test('closing the last reader while switching workspaces leaves no validation for a late bar reply', async (t) => {
  const cwd = 'C:/turn-close-old';
  const next = 'C:/turn-close-next';
  const validation = Promise.withResolvers();
  const sessionId = 'turn-close';
  const view = mount(t, {
    gitStatus: async (root) => {
      if (root === next) await validation.promise;
      return { repository: true, root, files: [] };
    },
    invokeCapability: async () => ({
      value: { supported: true, authoritative: true, files: [reviewFile('old.ts')], patch: '' },
    }),
  });
  setSessionChangesSource('last-turn');
  const states = {};
  const Probe = probes(states);
  const render = (project, active) =>
    act(async () => view.root.render(h(Probe, { name: 'a', cwd: project, sessionId, active })));
  await render(cwd, true);
  await view.settle();
  assert.equal(states.a.rows[0]?.path, 'old.ts');
  await render(next, true);
  await adoptLastTurnReview(sessionId, { files: [reviewFile('staged.ts')], leadPatch: null }, nextLastTurnRequest());
  await render('C:/turn-close-abandoned', false);
  const reply = adoptLastTurnReview(
    sessionId,
    { files: [reviewFile('late.ts')], leadPatch: null },
    nextLastTurnRequest()
  );
  assert.equal(reply, undefined, 'a late reply cannot stage rows for an abandoned workspace');
  await act(async () => validation.resolve());
  assert.deepEqual(states.a.rows, []);
});

test('closing workspace B drops its last-turn validation without interrupting workspace A for the same session', async (t) => {
  const cwdA = 'C:/turn-reader-a';
  const cwdB = 'C:/turn-reader-b';
  const sessionId = 'turn-two-workspaces';
  const validateB = Promise.withResolvers();
  let path = 'initial-a.ts';
  const view = mount(t, {
    gitStatus: async (cwd) => {
      if (cwd === cwdB) await validateB.promise;
      return { repository: true, root: cwd, files: [] };
    },
    invokeCapability: async () => ({
      value: { supported: true, authoritative: true, files: [reviewFile(path)], patch: '' },
    }),
  });
  setSessionChangesSource('last-turn');
  const states = {};
  const Probe = probes(states);
  const render = (activeB) =>
    act(async () =>
      view.root.render([
        h(Probe, { key: 'a', name: 'a', cwd: cwdA, sessionId, active: true }),
        h(Probe, { key: 'b', name: 'b', cwd: cwdB, sessionId, active: activeB }),
      ])
    );
  await render(false);
  await view.settle();
  assert.equal(states.a.rows[0]?.path, 'initial-a.ts');

  path = 'scheduler-b.ts';
  await render(true);
  let pendingB;
  await act(async () => {
    pendingB = states.b.refresh();
    await adoptLastTurnReview(
      sessionId,
      { files: [reviewFile('staged-b.ts')], leadPatch: null },
      nextLastTurnRequest()
    );
  });
  assert.equal(states.b.ready, false, 'B is still validating its repository');
  const lateBarTicket = nextLastTurnRequest();
  await render(false);

  path = 'refreshed-a.ts';
  await act(async () => {
    assert.equal(await states.a.refresh(), true);
    await adoptLastTurnReview(sessionId, { files: [reviewFile('late-b.ts')], leadPatch: null }, lateBarTicket);
    validateB.resolve();
    assert.equal(await pendingB, false);
  });
  assert.equal(states.a.root, cwdA);
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['refreshed-a.ts']
  );
  assert.deepEqual(states.b.rows, []);
});

test('a session-source refresh adopts a file whose patch moved while its counts held', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  let line = 'y';
  const view = mountSessionSource(t, async () => ({
    files: [sessionFile('a.ts')],
    patch: sessionPatch('a.ts', line),
  }));
  const states = {};
  const Probe = probes(states);
  await act(async () => view.root.render(h(Probe, { name: 'a', cwd: 'C:/patch', sessionId: 's-patch', active: true })));
  await view.settle(200);
  assert.match(states.a.rows[0].parts[0].patch, /\+y\n/);
  line = 'z';
  // Git evidence with the same counts.
  await act(async () => view.window.dispatchEvent(new view.window.Event('mixdog:git-changed')));
  await view.settle(3_000);
  await view.settle(200);
  assert.match(states.a.rows[0].parts[0].patch, /\+z\n/);
});

test('a session-source refresh re-reads a file listed without its patch', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  let line = 'y';
  const fileReads = [];
  const view = mount(t, {
    gitStatus: async (cwd) => ({ repository: true, root: cwd, files: [] }),
    invokeCapability: async (request) => {
      if (request.capability === 'getSessionReviewFilePatch') {
        fileReads.push(line);
        return { value: { path: 'big.ts', patch: sessionPatch('big.ts', line) } };
      }
      if (request.capability !== 'getSessionReviewDiff') return { value: null };
      const big = { ...sessionFile('big.ts'), patchOmitted: true, reason: 'too_large' };
      return { value: { supported: true, authoritative: true, files: [big], patch: '' } };
    },
  });
  view.window.localStorage.setItem(SOURCE_KEY, 'session');
  const state = { drawn: [] };
  function Pane() {
    const changes = useSessionChanges({ cwd: 'C:/omitted', sessionId: 's-omitted', active: true });
    const { withPatch } = useSessionChangePatches({
      cwd: 'C:/omitted',
      sessionId: 's-omitted',
      rows: changes.rows,
      selectedId: '',
    });
    state.drawn = changes.rows.map(withPatch);
    return null;
  }
  await act(async () => view.root.render(h(Pane)));
  await view.settle(200);
  await view.settle(200);
  assert.match(state.drawn[0].parts[0]?.patch ?? '', /\+y\n/);
  line = 'z';
  // Git evidence: same listing, same counts.
  await act(async () => view.window.dispatchEvent(new view.window.Event('mixdog:git-changed')));
  await view.settle(3_000);
  await view.settle(200);
  await view.settle(200);
  assert.deepEqual(fileReads, ['y', 'z']);
  assert.match(state.drawn[0].parts[0]?.patch ?? '', /\+z\n/);
});

test('Changes and standalone share the displayed omitted-file read even when its list cannot be cached', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const cwd = 'C:/oversized-omitted';
  const sessionId = 'oversized-omitted';
  const calls = [];
  const listRead = Promise.withResolvers();
  const fileRead = Promise.withResolvers();
  const patch = sessionPatch('omitted.ts', 'new contents');
  const view = mount(t, {
    gitStatus: async () => ({ repository: true, root: cwd, files: [] }),
    invokeCapability: async ({ capability, args }) => {
      if (capability !== 'getSessionReviewDiff' && capability !== 'getSessionReviewFilePatch') return { value: null };
      calls.push([capability, args]);
      if (capability === 'getSessionReviewFilePatch') {
        await fileRead.promise;
        return { value: { patch } };
      }
      if (calls.length > 1) return { value: { supported: true, files: [], patch: '' } };
      await listRead.promise;
      return {
        value: {
          supported: true,
          files: [{ ...sessionFile('omitted.ts'), patchOmitted: true, reason: 'too_large' }],
          patch: 'x'.repeat(SESSION_DIFF_CACHE_MAX_CHARS + 1),
        },
      };
    },
  });
  let drawn = [];
  function Pane() {
    const { rows } = useSessionChanges({ cwd, sessionId, active: true });
    const { withPatch } = useSessionChangePatches({ cwd, sessionId, rows, selectedId: 'omitted.ts' });
    drawn = rows.map(withPatch);
    return null;
  }
  setSessionChangesSource('session');
  await act(async () => view.root.render(h(Pane)));
  // Join the running list request so React can flush after the oversized
  // patch finishes its sliced parse, without waiting on an effect of that flush.
  await act(async () => {
    assert.equal(calls.length, 1);
    const pendingList = fetchSessionDiff(sessionId);
    listRead.resolve();
    await pendingList;
  });
  assert.equal(peekSessionDiff(sessionId), null);
  assert.deepEqual(calls, [
    ['getSessionReviewDiff', []],
    ['getSessionReviewFilePatch', ['omitted.ts']],
  ]);
  await act(async () => {
    const standalone = fetchSessionDiffFilePatch(sessionId, 'omitted.ts');
    fileRead.resolve();
    assert.equal(await standalone, patch);
  });
  await view.settle(200);
  assert.deepEqual(calls, [
    ['getSessionReviewDiff', []],
    ['getSessionReviewFilePatch', ['omitted.ts']],
  ]);
  assert.equal(drawn[0]?.parts[0]?.patch, patch);
});

test('session Changes retains cached rows across transient unmount and purges on session close', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const cwd = 'C:/scoped-readers';
  const sessionId = 'scoped-readers';
  const late = Promise.withResolvers();
  let reads = 0;
  const result = (line) => ({ value: { files: [sessionFile('a.ts')], patch: sessionPatch('a.ts', line) } });
  const view = mount(t, {
    gitStatus: async () => ({ repository: true, root: cwd, files: [] }),
    invokeCapability: async ({ capability }) => {
      if (capability !== 'getSessionReviewDiff') return { value: null };
      return ++reads === 2 ? late.promise : result('first');
    },
  });
  const states = {};
  const Probe = probes(states);
  const render = (a, b) =>
    act(async () =>
      view.root.render([
        h(Probe, { key: 'a', name: 'a', cwd, sessionId, active: a }),
        h(Probe, { key: 'b', name: 'b', cwd, sessionId, active: b }),
      ])
    );
  setSessionChangesSource('session');
  await render(true, true);
  await view.settle();
  assert.match(states.b.rows[0]?.parts[0]?.patch ?? '', /\+first/);
  await render(false, true);
  assert.equal(states.b.rows.length, 1, 'another reader still owns the list');
  let pending;
  await act(async () => {
    pending = states.b.refresh();
  });
  await render(false, false);
  // Transient hide/unmount keeps the cached entry in LRU for instant paint on re-show.
  assert.equal(states.b.rows.length, 1);
  await act(async () => {
    late.resolve(result('late'));
    assert.equal(await pending, true);
  });
  // Explicit session close purges the cached session entry.
  await act(async () => purgeSessionChanges(sessionId));
  const initialReady = [];
  function AfterPurge() {
    const state = useSessionChanges({ cwd, sessionId, active: false });
    initialReady.push(state.ready);
    return null;
  }
  await act(async () => view.root.render(h(AfterPurge)));
  assert.equal(initialReady[0], false, 'session close purge clears the cached entry');
});

test('the chip and the pane share one single-flight read per (root, source)', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  let reads = 0;
  const gate = Promise.withResolvers();
  const view = mount(t, {
    gitReview: async () => {
      reads += 1;
      await gate.promise;
      return { repository: true, root: 'C:/shared', base: 'HEAD', files: [reviewFile('a.ts', 2, 1)] };
    },
  });
  const states = {};
  const Probe = probes(states);
  await act(async () =>
    view.root.render([
      h(Probe, { key: 'chip', name: 'chip', cwd: 'C:/shared', sessionId: 's1', active: true }),
      h(Probe, { key: 'pane', name: 'pane', cwd: 'C:/shared', sessionId: 's2', active: true }),
    ])
  );
  await view.settle();
  assert.equal(states.chip.loading, true);
  // A foreground refresh while the read runs joins it.
  let joined;
  await act(async () => {
    joined = states.pane.refresh(true);
  });
  assert.equal(reads, 1);
  gate.resolve();
  await view.settle();
  assert.equal(await joined, true);
  assert.equal(reads, 1);
  assert.equal(states.chip.rows, states.pane.rows, 'both read the same cached entry');
  assert.equal(states.chip.summary.additions, 2);
  assert.equal(states.chip.loading, false);
});

test('a cwd switch keeps stale-while-revalidate rows visible while revalidating in place', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  let projectFiles = [reviewFile('old.ts', 7, 3)];
  let gate = null;
  const view = mount(t, {
    gitReview: async (cwd) => {
      if (cwd === 'C:/merge/wt') {
        return { repository: true, root: 'C:/merge/wt', base: 'HEAD', files: [reviewFile('wt.ts', 2)] };
      }
      await gate?.promise;
      return { repository: true, root: 'C:/merge/project', base: 'HEAD', files: projectFiles };
    },
  });
  const states = {};
  const Probe = probes(states);
  const render = (cwd) =>
    act(async () => view.root.render(h(Probe, { name: 'a', cwd, sessionId: 's-merge', active: true })));
  await render('C:/merge/project');
  await view.settle(200);
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['old.ts']
  );
  await render('C:/merge/wt');
  await view.settle(200);
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['wt.ts']
  );
  // Returning to the project folder keeps its cached snapshot visible while revalidating in place.
  projectFiles = [];
  gate = Promise.withResolvers();
  await render('C:/merge/project');
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['old.ts'],
    'cached rows stay visible while the revalidation read runs'
  );
  assert.equal(states.a.ready, true);
  await view.settle(200);
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['old.ts'],
    'cached rows remain visible until the background revalidation settles'
  );
  gate.resolve();
  await view.settle(200);
  assert.deepEqual(states.a.rows, []);
  assert.equal(states.a.loading, false);
  // The same cwd re-rendered later keeps what it read.
  projectFiles = [reviewFile('new.ts', 1)];
  await act(async () => states.a.refresh(true));
  await view.settle(200);
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['new.ts']
  );
});

function mountEvidence(t, name) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const cwd = `C:/evidence-${name}`;
  const evidence = { files: [reviewFile('a.ts')], reads: 0, visibility: 'visible' };
  const view = mount(t, {
    gitReview: async () => {
      evidence.reads += 1;
      return { repository: true, root: cwd, base: 'HEAD', files: evidence.files };
    },
  });
  Object.defineProperty(view.document, 'visibilityState', { configurable: true, get: () => evidence.visibility });
  const states = {};
  const Probe = probes(states);
  const render = (props = {}) =>
    act(async () => view.root.render(h(Probe, { name: 'a', cwd, sessionId: 's', active: true, ...props })));
  const gitChanged = (count = 1) =>
    act(async () => {
      for (let event = 0; event < count; event += 1) {
        view.window.dispatchEvent(new view.window.Event('mixdog:git-changed'));
      }
    });
  const setVisibility = (visibility) =>
    act(async () => {
      evidence.visibility = visibility;
      view.document.dispatchEvent(new view.window.Event('visibilitychange'));
    });
  return { view, evidence, states, render, gitChanged, setVisibility };
}

test('re-renders and time alone never re-read a Git source', async (t) => {
  const { view, evidence, render } = mountEvidence(t, 'clock');
  await render();
  await view.settle();
  assert.equal(evidence.reads, 1);
  await render();
  await view.settle(20_000);
  assert.equal(evidence.reads, 1);
});

test('git-changed re-reads at once, with no timer holding it back', async (t) => {
  const { view, evidence, states, render, gitChanged } = mountEvidence(t, 'at-once');
  await render();
  await view.settle();
  evidence.files = [reviewFile('a.ts'), reviewFile('b.ts', 0, 4)];
  await gitChanged();
  await view.settle();
  assert.equal(evidence.reads, 2);
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['a.ts', 'b.ts']
  );
});

test('a burst of git-changed events costs the run in flight plus one trailing run', async (t) => {
  const { view, evidence, render, gitChanged } = mountEvidence(t, 'burst');
  await render();
  await view.settle();
  await gitChanged(5);
  await view.settle();
  assert.equal(evidence.reads, 3);
});

test('a hidden window reads nothing and catches up once visible', async (t) => {
  const { view, evidence, states, render, gitChanged, setVisibility } = mountEvidence(t, 'hidden');
  await render();
  await view.settle();
  await setVisibility('hidden');
  await gitChanged();
  await view.settle(60_000);
  assert.equal(evidence.reads, 1);
  assert.equal(await states.a.refresh(true), false, 'a hidden refresh is not adopted');
  await setVisibility('visible');
  await view.settle();
  assert.equal(evidence.reads, 2);
});

test('an inactive reader releases the evidence watch', async (t) => {
  const { view, evidence, render, gitChanged } = mountEvidence(t, 'inactive');
  await render();
  await view.settle();
  await render({ active: false });
  await gitChanged();
  await view.settle(60_000);
  assert.equal(evidence.reads, 1);
});
test('staged and unstaged count lines afresh on evidence and refresh; nothing re-reads on a clock', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  // The main process's reused stats are keyed by status only: a growing file
  // keeps its old count there.
  let lines = 1;
  let reused = 0;
  const options = [];
  const view = mount(t, {
    gitStatus: async (_cwd, request) => {
      options.push(request?.reuseLineStats);
      if (request?.reuseLineStats) reused ||= lines;
      else reused = lines;
      const additions = reused;
      return {
        repository: true,
        root: 'C:/fresh',
        files: [
          {
            path: 'grow.ts',
            index: ' ',
            worktree: 'M',
            untracked: false,
            stagedAdditions: 0,
            stagedDeletions: 0,
            unstagedAdditions: additions,
            unstagedDeletions: 0,
          },
        ],
      };
    },
  });
  setSessionChangesSource('unstaged');
  const states = {};
  const Probe = probes(states);
  await act(async () => view.root.render(h(Probe, { name: 'a', cwd: 'C:/fresh', sessionId: 's', active: true })));
  await view.settle();
  assert.equal(states.a.summary.additions, 1);
  lines = 3;
  await act(async () => view.window.dispatchEvent(new view.window.Event('mixdog:git-changed')));
  await view.settle(3_000);
  assert.equal(states.a.summary.additions, 3, 'Git evidence counts the grown file');
  lines = 5;
  await act(async () => states.a.refresh(true));
  await view.settle();
  assert.equal(states.a.summary.additions, 5, 'an explicit refresh counts afresh');
  assert.ok(options.length >= 3);
  assert.ok(options.every((reuse) => reuse === false));
  options.length = 0;
  await view.settle(30 * 60_000);
  assert.deepEqual(options, [], 'no evidence, no read');
});

/** A Git tree of `count` files (+2 −1 each) served by the batch IPC, with the
 *  per-file read only for paths the batch omits. */
function mountTree(t, root, count, { omit = () => false, patchOf: patchFor } = {}) {
  const files = Array.from({ length: count }, (_, index) =>
    reviewFile(`src/f${String(index).padStart(3, '0')}.ts`, 2, 1)
  );
  /** Per-path added text (default 'new'): content that moves without the counts. */
  const text = new Map();
  const patchOf =
    patchFor ??
    ((path) =>
      `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1,1 +1,2 @@\n-old\n+${text.get(path) ?? 'new'}\n+more\n`);
  const calls = { reviews: 0, batches: [], singles: [] };
  const view = mount(t, {
    gitReview: async () => {
      calls.reviews += 1;
      return { repository: true, root, base: 'HEAD', files };
    },
    gitReviewDiffs: async (_cwd, requested, source) => {
      calls.batches.push(requested.map((file) => file.path));
      assert.equal(source, 'uncommitted');
      const patches = [];
      const omitted = [];
      for (const { path } of requested) {
        if (omit(path)) omitted.push(path);
        else patches.push({ path, patch: patchOf(path) });
      }
      return { patches, omitted };
    },
    gitReviewDiff: async (_cwd, path) => {
      calls.singles.push(path);
      return patchOf(path);
    },
  });
  setSessionChangesSource('uncommitted');
  const state = { renders: 0, drawn: [], capped: false };
  function Pane({ selectedId = '' }) {
    const changes = useSessionChanges({ cwd: root, sessionId: root, active: true });
    const { withPatch, capped } = useSessionChangePatches({
      cwd: root,
      sessionId: root,
      rows: changes.rows,
      selectedId,
    });
    state.renders += 1;
    state.capped = capped;
    state.drawn = changes.rows.map(withPatch);
    return null;
  }
  const render = (props = {}) => act(async () => view.root.render(h(Pane, props)));
  // Every queued read resolves without advancing time; landed patches are announced after 100ms.
  const drain = async () => {
    await act(async () => {
      for (let index = 0; index < 5_000; index += 1) await Promise.resolve();
    });
    await view.settle(100);
  };
  const gitChanged = async () => {
    await act(async () => view.window.dispatchEvent(new view.window.Event('mixdog:git-changed')));
    await view.settle(3_000);
    await drain();
  };
  return { view, files, text, calls, state, render, drain, gitChanged };
}

test('a file whose content moved without moving its counts re-reads by its review revision, alone', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const tree = mountTree(t, 'C:/revision', 10);
  tree.files.forEach((file, index) => {
    tree.files[index] = { ...file, revision: '10:1' };
  });
  const { calls, state } = tree;
  await tree.render();
  await tree.drain();
  assert.equal(calls.batches.length, 1);
  const shown = state.drawn;
  assert.match(shown[3].parts[0].patch, /\+new\n/);
  // Same status and counts, new content: only the revision moved.
  tree.text.set('src/f003.ts', 'edited');
  tree.files[3] = { ...tree.files[3], revision: '10:2' };
  await tree.gitChanged();
  assert.deepEqual(calls.batches.slice(1), [['src/f003.ts']], 'the moved revision re-reads that file alone');
  assert.match(state.drawn[3].parts[0].patch, /\+edited\n/, 'the stale patch is replaced');
  assert.ok(state.drawn.every((row, index) => index === 3 || row === shown[index]));
  // An unchanged revision reads nothing on the next evidence.
  await tree.gitChanged();
  assert.equal(calls.batches.length, 2);
});

test('batch patches for files named __proto__, constructor and toString land on those files', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const tree = mountTree(t, 'C:/proto', 5);
  const special = ['__proto__', 'constructor', 'toString'];
  special.forEach((path, index) => {
    tree.files[index] = { ...tree.files[index], path };
  });
  await tree.render();
  await tree.drain();
  for (const path of [...special, tree.files[3].path, tree.files[4].path]) {
    const row = tree.state.drawn.find((entry) => entry.path === path);
    assert.ok(row, path);
    assert.match(row.parts[0].patch, new RegExp(`diff --git a/${path} b/${path}`), path);
  }
  assert.equal(tree.calls.singles.length, 0, 'the batch served them; no per-file fallback');
});

test('staged and unstaged carry no revision: Git evidence re-reads the drawn files, an unchanged text draws nothing new', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const text = { 'a.ts': 'one', 'b.ts': 'two' };
  const reads = [];
  const stagedFile = (path) => ({
    path,
    index: 'M',
    worktree: ' ',
    untracked: false,
    stagedAdditions: 1,
    stagedDeletions: 1,
    unstagedAdditions: 0,
    unstagedDeletions: 0,
  });
  const view = mount(t, {
    gitStatus: async () => ({ repository: true, root: 'C:/index', files: [stagedFile('a.ts'), stagedFile('b.ts')] }),
    gitDiff: async (_cwd, path, staged) => {
      reads.push([path, staged]);
      return `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-old\n+${text[path]}\n`;
    },
  });
  setSessionChangesSource('staged');
  let drawn = [];
  function Pane() {
    const changes = useSessionChanges({ cwd: 'C:/index', sessionId: 'index', active: true });
    const { withPatch } = useSessionChangePatches({
      cwd: 'C:/index',
      sessionId: 'index',
      rows: changes.rows,
      selectedId: '',
    });
    drawn = changes.rows.map(withPatch);
    return null;
  }
  const drain = async () => {
    await act(async () => {
      for (let index = 0; index < 500; index += 1) await Promise.resolve();
    });
    await view.settle(100);
  };
  await act(async () => view.root.render(h(Pane)));
  await drain();
  assert.deepEqual(reads, [
    ['a.ts', true],
    ['b.ts', true],
  ]);
  const shown = drawn;
  // `git add` of new content with the same counts: only evidence tells.
  text['a.ts'] = 'uno';
  await act(async () => view.window.dispatchEvent(new view.window.Event('mixdog:git-changed')));
  await view.settle(3_000);
  await drain();
  assert.equal(reads.length, 4, 'evidence re-reads each drawn file once');
  assert.match(drawn[0].parts[0].patch, /\+uno\n/);
  assert.equal(drawn[1], shown[1], 'a re-read with the same text keeps the drawn row');
  // The safety tick is not evidence: no patch read.
  await view.settle(30_000);
  await drain();
  assert.equal(reads.length, 4);
});

test('the 12 MiB set limit counts UTF-8 bytes, not UTF-16 units', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  // Five files of 1,000 added lines of 1,000 '한' (3 bytes each): ~5M units,
  // ~15 MB of UTF-8; each file stays under 3 MiB and each line under 1 MiB.
  const body = `+${'한'.repeat(1_000)}\n`.repeat(1_000);
  const tree = mountTree(t, 'C:/multibyte', 5, {
    patchOf: (path) => `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -0,0 +1,1000 @@\n${body}`,
  });
  tree.files.forEach((file, index) => {
    tree.files[index] = reviewFile(file.path, 1_000, 0);
  });
  const { calls, state } = tree;
  await tree.render({ selectedId: 'src/f000.ts' });
  await tree.drain();
  assert.equal(calls.batches.length, 1, 'the set is uncapped by files and lines, so it reads whole');
  assert.ok(
    state.drawn.every((row) => !row.patchTooLarge && row.parts.length === 1),
    'no single file is too large'
  );
  assert.ok(body.length * 5 < 12 * 1024 * 1024, 'under the limit in UTF-16 units');
  assert.equal(state.capped, true, 'over 12 MiB in UTF-8 bytes');
});

test('an uncapped set reads every patch in ONE batch; a refresh reads only the files whose rows moved', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const tree = mountTree(t, 'C:/eager', 100, {
    omit: (path) => path === 'src/f009.ts' && tree.files[9].additions === 9,
  });
  const { calls, state } = tree;
  await tree.render();
  await tree.drain();
  assert.equal(calls.reviews, 1);
  assert.equal(state.capped, false, '100 files, 300 lines: not capped');
  assert.equal(calls.batches.length, 1, 'one batch per refresh');
  assert.equal(calls.batches[0].length, 100, 'every file at once, folded or not');
  assert.deepEqual(calls.singles, []);
  assert.ok(state.drawn.every((row) => !row.patchPending && row.parts.length === 1));
  // Our own reads are not Git evidence: nothing re-reads short of the safety lane.
  await tree.view.settle(20_000);
  assert.equal(calls.reviews, 1);
  // Evidence that moved nothing reads no patch and keeps every drawn row.
  const shown = state.drawn;
  await tree.gitChanged();
  assert.equal(calls.reviews, 2);
  assert.equal(calls.batches.length, 1, 'an unchanged refresh reads no patch');
  assert.ok(
    state.drawn.every((row, index) => row === shown[index]),
    'unchanged files keep their drawn row'
  );
  // One file's counts moved: the summary plus that file alone.
  tree.files[7] = reviewFile(tree.files[7].path, 3, 1);
  await tree.gitChanged();
  assert.equal(calls.reviews, 3);
  assert.deepEqual(calls.batches.slice(1), [['src/f007.ts']], 'a changed file re-reads only itself');
  assert.ok(state.drawn.every((row, index) => index === 7 || row === shown[index]));
  // A path the batch cannot serve is read on its own.
  tree.files[9] = reviewFile(tree.files[9].path, 9, 1);
  await tree.gitChanged();
  assert.deepEqual(calls.batches.at(-1), ['src/f009.ts']);
  assert.deepEqual(calls.singles, ['src/f009.ts']);
  assert.equal(state.drawn[9].parts.length, 1);
  // The safety tick that finds nothing new reads nothing more.
  await tree.view.settle(30_000);
  await tree.drain();
  assert.equal(calls.batches.length, 3);
  assert.equal(calls.singles.length, 1);
});

test('a capped set (over 128 files) reads only the selected file; picking another reads that one', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const tree = mountTree(t, 'C:/capped', 433);
  const { calls, state } = tree;
  await tree.render({ selectedId: 'src/f000.ts' });
  await tree.drain();
  assert.equal(state.capped, true);
  assert.deepEqual(calls.batches, [['src/f000.ts']], 'only the selected file is read');
  assert.equal(state.drawn[0].parts.length, 1);
  assert.ok(
    state.drawn.slice(1).every((row) => row.patchPending),
    'the others list counts only'
  );
  await tree.render({ selectedId: 'src/f005.ts' });
  await tree.drain();
  assert.deepEqual(calls.batches.slice(1), [['src/f005.ts']]);
  // Back to a file already read, and an unchanged refresh: nothing is read.
  await tree.render({ selectedId: 'src/f000.ts' });
  await tree.gitChanged();
  assert.equal(calls.reviews, 2);
  assert.equal(calls.batches.length, 2);
});

test('a set past 9,000 changed lines is capped; a file past 15,000 lines is never read', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const tree = mountTree(t, 'C:/lines', 3);
  tree.files[0] = reviewFile(tree.files[0].path, 15_001, 0);
  const { calls, state } = tree;
  await tree.render({ selectedId: 'src/f000.ts' });
  await tree.drain();
  assert.equal(state.capped, true, '15,005 changed lines in 3 files');
  assert.deepEqual(calls.batches, [], 'the selected file is past the per-file limit');
  assert.deepEqual(calls.singles, []);
});

test('a patch past 3 MiB is not kept: the file reads as too large to display', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const huge = `diff --git a/big.txt b/big.txt\n--- a/big.txt\n+++ b/big.txt\n@@ -1 +1 @@\n-a\n+${'x'.repeat(3 * 1024 * 1024)}\n`;
  const view = mount(t, {
    gitReview: async () => ({ repository: true, root: 'C:/bytes', base: 'HEAD', files: [reviewFile('big.txt', 1, 1)] }),
    gitReviewDiffs: async () => ({ patches: [{ path: 'big.txt', patch: huge }], omitted: [] }),
  });
  setSessionChangesSource('uncommitted');
  let drawn = [];
  function Pane() {
    const changes = useSessionChanges({ cwd: 'C:/bytes', sessionId: 'bytes', active: true });
    const { withPatch } = useSessionChangePatches({
      cwd: 'C:/bytes',
      sessionId: 'bytes',
      rows: changes.rows,
      selectedId: '',
    });
    drawn = changes.rows.map(withPatch);
    return null;
  }
  await act(async () => view.root.render(h(Pane)));
  await act(async () => {
    for (let index = 0; index < 2_000; index += 1) await Promise.resolve();
  });
  await view.settle(100);
  assert.equal(drawn[0].patchTooLarge, true);
  assert.equal(drawn[0].parts.length, 0);
});

test('a failed lazy file read shows a retryable failure, never "no textual differences", and the next generation retries it', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const patch = 'diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1,1 +1,2 @@\n-old\n+new\n+more\n';
  let fail = true;
  let reads = 0;
  const view = mount(t, {
    gitReview: async () => ({ repository: true, root: 'C:/retry', base: 'HEAD', files: [reviewFile('a.ts', 2, 1)] }),
    gitReviewDiff: async () => {
      reads += 1;
      if (fail) throw new Error('git failed');
      return patch;
    },
  });
  setSessionChangesSource('uncommitted');
  let drawn = [];
  let refresh;
  function Pane() {
    const changes = useSessionChanges({ cwd: 'C:/retry', sessionId: 'retry', active: true });
    const { withPatch } = useSessionChangePatches({
      cwd: 'C:/retry',
      sessionId: 'retry',
      rows: changes.rows,
      selectedId: '',
    });
    drawn = changes.rows.map(withPatch);
    refresh = changes.refresh;
    return null;
  }
  const drain = () =>
    act(async () => {
      for (let index = 0; index < 2_000; index += 1) await Promise.resolve();
    });
  await act(async () => view.root.render(h(Pane)));
  await drain();
  await view.settle(200);
  assert.equal(reads, 1);
  assert.equal(drawn[0].patchFailed, true);
  assert.equal(drawn[0].parts.length, 0, 'a failure is not an empty successful diff');
  // A Refresh reads the tree again (a new generation) and asks the file again.
  fail = false;
  await act(async () => {
    await refresh(true);
  });
  await drain();
  await view.settle(200);
  assert.equal(reads, 2);
  assert.equal(drawn[0].patchFailed, undefined);
  assert.equal(drawn[0].parts.length, 1);
});

test('a lane revision on the publication envelope alone reads nothing: only file-changing activity does', async (t) => {
  let reads = 0;
  const view = mount(t, {
    invokeCapability: async () => {
      reads += 1;
      return { value: { supported: true, files: [], patch: '' } };
    },
  });
  const states = {};
  const Probe = probes(states);
  const snapshot = { sessionId: 'lane-rev', items: [{ id: 'last', completedAt: 1 }], busy: false };
  const publish = (contentRevision) =>
    act(async () => {
      defaultSessionLaneStore.apply({
        sessionId: 'lane-rev',
        frameSource: 'live',
        snapshot: { ...snapshot },
        contentRevision,
      });
    });
  await publish(1);
  await act(async () => view.root.render(h(Probe, { name: 'a', cwd: undefined, sessionId: 'lane-rev', active: true })));
  await view.settle();
  const wait = (ms) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));
  await wait(50);
  assert.equal(reads, 1);
  // Lane publications that cannot change files (the revision moves, the items do not) read nothing.
  await publish(2);
  await publish(3);
  await wait(400);
  assert.equal(reads, 1);
});

test('without a publication revision, a tool completing before the last transcript item still refreshes the session diff', async (t) => {
  let reads = 0;
  const view = mount(t, {
    invokeCapability: async () => {
      reads += 1;
      return { value: { supported: true, files: [], patch: '' } };
    },
  });
  const states = {};
  const Probe = probes(states);
  const items = (editStatus) => [
    { kind: 'tool', id: 'edit-tool', name: 'edit', status: editStatus },
    { id: 'last', completedAt: 1 },
  ];
  const publish = (editStatus) =>
    act(async () => {
      defaultSessionLaneStore.apply({
        sessionId: 'lane-no-rev',
        frameSource: 'live',
        snapshot: { sessionId: 'lane-no-rev', items: items(editStatus), busy: true },
      });
    });
  await publish('running');
  await act(async () =>
    view.root.render(h(Probe, { name: 'a', cwd: undefined, sessionId: 'lane-no-rev', active: true }))
  );
  await view.settle();
  const wait = (ms) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));
  await wait(50);
  assert.equal(reads, 1);
  await publish('running');
  await wait(400);
  assert.equal(reads, 1, 'an identical frame reads nothing');
  // The edit tool (not the last item) completes.
  await publish('completed');
  for (let waited = 0; reads < 2 && waited < 5_000; waited += 20) await wait(20);
  assert.equal(reads, 2);
});

test('with a publication revision the lane comparison never scans the transcript', async (t) => {
  const view = mount(t, { invokeCapability: async () => ({ value: { supported: true, files: [], patch: '' } }) });
  let scans = 0;
  const rows = Array.from({ length: 2_000 }, (_, index) => ({
    id: `row-${index}`,
    get streaming() {
      scans += 1;
      return false;
    },
  }));
  const states = {};
  const Probe = probes(states);
  const publish = (contentRevision) =>
    act(async () => {
      defaultSessionLaneStore.apply({
        sessionId: 'lane-scan',
        frameSource: 'live',
        snapshot: { sessionId: 'lane-scan', items: rows.map((row) => Object.create(row)), busy: false },
        ...(contentRevision === undefined ? {} : { contentRevision }),
      });
    });
  await publish(1);
  await act(async () =>
    view.root.render(h(Probe, { name: 'a', cwd: undefined, sessionId: 'lane-scan', active: true }))
  );
  await view.settle();
  await publish(2);
  const afterMove = scans;
  // Same-revision frames (deltas) are compared by revision, not by transcript.
  for (let frame = 0; frame < 5; frame += 1) await publish(2);
  await view.settle();
  assert.ok(
    scans - afterMove < rows.length,
    `a revisioned lane is not scanned per frame (saw ${scans - afterMove} field reads)`
  );
});

test('a newer-generation lazy read failure is shown beside the last good text, then clears on success', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const patch = 'diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1,1 +1,2 @@\n-old\n+new\n+more\n';
  let fail = false;
  const view = mount(t, {
    gitReview: async () => ({ repository: true, root: 'C:/stale', base: 'HEAD', files: [reviewFile('a.ts', 2, 1)] }),
    gitReviewDiff: async () => {
      if (fail) throw new Error('git failed');
      return patch;
    },
  });
  setSessionChangesSource('uncommitted');
  let drawn = [];
  let refresh;
  function Pane() {
    const changes = useSessionChanges({ cwd: 'C:/stale', sessionId: 'stale', active: true });
    const { withPatch } = useSessionChangePatches({
      cwd: 'C:/stale',
      sessionId: 'stale',
      rows: changes.rows,
      selectedId: '',
    });
    drawn = changes.rows.map(withPatch);
    refresh = changes.refresh;
    return null;
  }
  const drain = () =>
    act(async () => {
      for (let index = 0; index < 2_000; index += 1) await Promise.resolve();
    });
  await act(async () => view.root.render(h(Pane)));
  await drain();
  await view.settle(200);
  assert.equal(drawn[0].parts.length, 1);
  assert.equal(drawn[0].patchFailed, undefined);
  fail = true;
  await act(async () => {
    await refresh(true);
  });
  await drain();
  await view.settle(200);
  assert.equal(drawn[0].patchFailed, true, 'the current generation failed');
  assert.equal(drawn[0].parts.length, 1, 'the last good text stays readable');
  fail = false;
  await act(async () => {
    await refresh(true);
  });
  await drain();
  await view.settle(200);
  assert.equal(drawn[0].patchFailed, undefined);
  assert.equal(drawn[0].parts.length, 1);
});

test('a read that only failed is unknown, never an answered empty list; the next good read answers it', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  let fail = true;
  const view = mount(t, {
    gitReview: async () => {
      if (fail) throw new Error('Mixdog session request timed out: invokeDesktopOperation (gitReview).');
      return { repository: true, root: 'C:/unknown', base: 'HEAD', files: [reviewFile('a.ts', 3)] };
    },
  });
  const states = {};
  const Probe = probes(states);
  await act(async () =>
    view.root.render(h(Probe, { name: 'a', cwd: 'C:/unknown', sessionId: 'unknown', active: true }))
  );
  await view.settle();
  assert.match(states.a.error, /timed out/);
  assert.equal(states.a.ready, false, 'the island keeps its first-read placeholder instead of hiding as "no changes"');
  assert.equal(states.a.repository, false);
  fail = false;
  // Retried on the next evidence, like any read.
  await act(async () => view.window.dispatchEvent(new view.window.Event('mixdog:git-changed')));
  await view.settle(3_000);
  assert.equal(states.a.ready, true);
  assert.equal(states.a.error, '');
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['a.ts']
  );
});

test('failed reads keep the last good rows and retry on the next evidence, never after a slow-read gap', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const outcomes = ['ok', 'hang-then-fail', 'fail', 'ok'];
  let reads = 0;
  const view = mount(t, {
    gitReview: async () => {
      const outcome = outcomes[reads] ?? 'ok';
      reads += 1;
      // Cut off at the git read deadline: timed as a run, its 60 s would set a 5 min gap.
      if (outcome === 'hang-then-fail') {
        await new Promise((resolve) => setTimeout(resolve, 60_000));
        throw new Error('git status timed out after 60000ms');
      }
      if (outcome === 'fail') throw new Error('fatal: .git/index: index file open failed: Permission denied');
      return { repository: true, root: 'C:/backoff', base: 'HEAD', files: [reviewFile('a.ts')] };
    },
  });
  const states = {};
  const Probe = probes(states);
  await act(async () =>
    view.root.render(h(Probe, { name: 'a', cwd: 'C:/backoff', sessionId: 'backoff', active: true }))
  );
  const evidence = () => act(async () => view.window.dispatchEvent(new view.window.Event('mixdog:git-changed')));
  await view.settle();
  assert.equal(reads, 1);
  await evidence();
  await view.settle(3_000);
  assert.equal(reads, 2);
  await view.settle(60_000);
  assert.match(states.a.error, /timed out/);
  assert.equal(states.a.ready, true);
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['a.ts'],
    'a failed read is unknown, never "no changes"'
  );
  await view.settle(3_000);
  assert.equal(reads, 2, 'a failure starts no timer of its own');
  await evidence();
  await view.settle(125);
  assert.equal(reads, 3, 'the next evidence retries at once: the cut-off read set no slow-read gap');
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['a.ts']
  );
  await view.settle(10 * 60_000);
  assert.equal(reads, 3, 'nor does a second failure');
  await evidence();
  await view.settle(3_000);
  assert.equal(reads, 4);
  assert.equal(states.a.error, '');
});

test('"This branch" never shows the rows of the branch left, though the reads after the switch fail', async (t) => {
  const cwd = 'C:/work/switched';
  const session = 'switched';
  let answer = async () => ({
    repository: true,
    root: cwd,
    base: 'origin/main',
    files: [reviewFile('left-a.ts'), reviewFile('left-b.ts')],
  });
  const view = mount(t, { gitReview: () => answer() });
  setSessionChangesSource('branch');
  t.after(() => purgeSessionChanges(session));
  // A lane tells its readers in a frame.
  const told = () => new Promise((resolve) => setTimeout(resolve, 40));
  const checkout = (branch) =>
    act(async () => {
      defaultSessionLaneStore.apply({
        sessionId: session,
        snapshot: {
          sessionId: session,
          items: [],
          // The core writes the same folder with Windows separators.
          workspace: { cwd: 'C:\\work\\switched', projectPath: cwd, repoCommonDir: `${cwd}/.git`, branch },
        },
      });
      await told();
    });
  await checkout('left');
  const states = {};
  const Probe = probes(states);
  const render = (shown) =>
    act(async () => view.root.render(shown && h(Probe, { name: 'a', cwd, sessionId: session, active: true })));
  const seen = () => [states.a.repository, states.a.rows.map((row) => row.path)];
  await render(true);
  await view.settle();
  assert.deepEqual(seen(), [true, ['left-a.ts', 'left-b.ts']]);
  // A read of the branch left is still out as the checkout moves; every later one fails.
  const late = Promise.withResolvers();
  const old = answer;
  answer = () => late.promise;
  await act(async () => view.window.dispatchEvent(new view.window.Event('mixdog:git-changed')));
  answer = async () => {
    throw new Error('offline');
  };
  await checkout('taken');
  assert.deepEqual(seen(), [false, []], 'at once');
  await act(async () => late.resolve(await old()));
  await view.settle();
  assert.deepEqual(seen(), [false, []], 'after the late answer and the failed read');
  assert.equal(states.a.error, 'offline');
  assert.equal(states.a.loading, false);
  await render(false);
  await render(true);
  await view.settle();
  assert.deepEqual(seen(), [false, []], 'a later mount');
  answer = async () => ({ repository: true, root: cwd, base: 'origin/main', files: [reviewFile('taken.ts')] });
  await act(async () => view.window.dispatchEvent(new view.window.Event('mixdog:git-changed')));
  await view.settle();
  assert.deepEqual(seen(), [true, ['taken.ts']]);
  // A lane without its workspace (a reconnect) says nothing about the branch.
  await act(async () => {
    defaultSessionLaneStore.apply({ sessionId: session, snapshot: { sessionId: session, items: [], workspace: null } });
    await told();
  });
  assert.deepEqual(seen(), [true, ['taken.ts']]);
});

test('a root that is not a repository falls back to the session diff', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  let reviews = 0;
  const capabilities = [];
  const view = mount(t, {
    gitReview: async () => {
      reviews += 1;
      return { repository: false, root: '', base: '', files: [] };
    },
    invokeCapability: async (request) => {
      // The agent catalog is the core's `agents` section; the test host serves its first read through this capability.
      if (request.capability === 'listAgents') return { value: [] };
      capabilities.push(request.capability);
      return {
        value: {
          supported: true,
          authoritative: true,
          complete: true,
          files: [{ path: 'notes.txt', status: 'A', additions: 2, deletions: 0 }],
          patch: '',
        },
      };
    },
  });
  const states = {};
  const Probe = probes(states);
  const props = { name: 'a', cwd: 'C:/plain-folder', sessionId: 'plain', active: true };
  await act(async () => view.root.render(h(Probe, { ...props, gitOnly: true })));
  await view.settle();
  assert.equal(states.a.ready, true);
  assert.equal(states.a.repository, false);
  assert.deepEqual(capabilities, [], 'the Git chip has its answer without reading a session diff');
  await act(async () => view.root.render(h(Probe, props)));
  await view.settle();
  assert.equal(states.a.repository, false);
  assert.deepEqual(capabilities, ['getSessionReviewDiff']);
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['notes.txt']
  );
  // The Git watch is gone: Git evidence no longer asks Git.
  await act(async () => view.window.dispatchEvent(new view.window.Event('mixdog:git-changed')));
  await view.settle(10_000);
  assert.equal(reviews, 1);
});

test('the unstaged source carries the untracked files the status did not list; staged does not', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const untrackedFile = {
    path: 'new.ts',
    index: '?',
    worktree: '?',
    untracked: true,
    stagedAdditions: 0,
    stagedDeletions: 0,
    unstagedAdditions: 2,
    unstagedDeletions: 0,
  };
  const view = mount(t, {
    gitStatus: async () => ({
      repository: true,
      root: 'C:/omitted',
      files: [untrackedFile],
      untrackedOmitted: 199_000,
    }),
    gitDiff: async () => '',
  });
  let seen = null;
  function Probe() {
    seen = useSessionChanges({ cwd: 'C:/omitted', sessionId: 'omitted', active: true });
    return null;
  }
  const drain = async () => {
    await act(async () => {
      for (let index = 0; index < 500; index += 1) await Promise.resolve();
    });
    await view.settle(100);
  };
  setSessionChangesSource('unstaged');
  await act(async () => view.root.render(h(Probe)));
  await drain();
  assert.equal(seen.rows.length, 1);
  assert.equal(seen.untrackedOmitted, 199_000);
  setSessionChangesSource('staged');
  await drain();
  assert.equal(seen.untrackedOmitted, 0);
});

test('the completion digest tells two calls that traded places apart, next to each other and far apart', () => {
  const call = (id) => ({ id, kind: 'tool', name: 'read', status: 'completed', completedAt: 1, result: 'ok' });
  const first = call('call-1');
  const second = call('call-953');
  assert.notEqual(completionDigest([second, first]), completionDigest([first, second]));
  // Places 13 and 318 of a long transcript, for two thousand pairs of calls: no trade leaves the digest as it was.
  const base = Array.from({ length: 400 }, (_, index) => call(`held-${index}`));
  let same = 0;
  for (let pair = 0; pair < 2000; pair += 1) {
    const left = call(`left-${pair}`);
    const right = call(`right-${pair}`);
    const placed = base.with(13, left).with(318, right);
    const traded = base.with(13, right).with(318, left);
    if (completionDigest(placed) === completionDigest(traded)) same += 1;
    assert.notEqual(completionDigest(base.with(13, left)), completionDigest(base), "a call in another one's place");
  }
  assert.equal(same, 0);
  // A list carried on from another gives the digest of the list read whole.
  assert.equal(completionDigest(base.slice()), completionDigest(base));
});

test('the last view of a repository retains its Changes entry in LRU so remount paints immediately and revalidates in place', async (t) => {
  const { view, states, calls } = await readSource(t, 'uncommitted');
  assert.equal(states.a.ready, true);
  await act(async () => view.root.render(null));
  await view.settle();
  const firstRender = [];
  function Remount() {
    const state = useSessionChanges({ cwd: 'C:/switch-uncommitted', sessionId: 's1', active: true });
    firstRender.push(state.ready);
    states.a = state;
    return null;
  }
  await act(async () => view.root.render(h(Remount)));
  assert.equal(firstRender[0], true, 'cached snapshot paints immediately on remount');
  await view.settle();
  assert.equal(states.a.ready, true);
  assert.equal(calls.length, 2, 'the entry revalidated in place');
  await act(async () => view.root.render(null));
});

test('the dock Git snapshot stays cached in bounded LRU across transient unmounts and clears on purge or eviction', async (t) => {
  const view = mount(t, { gitStatus: async () => switchStatus });
  const { purgeDockGitState, readCachedDockGitState, requestDockGitState, retainDockGitState } = await import(
    './utility-dock-git-state.ts'
  );
  const first = retainDockGitState('C:/dock-release');
  const second = retainDockGitState('C:/dock-release');
  await requestDockGitState('C:/dock-release');
  assert.equal(readCachedDockGitState('C:/dock-release').ready, true);
  first();
  assert.equal(readCachedDockGitState('C:/dock-release').ready, true, 'another view still shows it');
  second();
  assert.equal(readCachedDockGitState('C:/dock-release').ready, true, 'retained in bounded LRU after transient hide');
  purgeDockGitState('C:/dock-release');
  assert.equal(readCachedDockGitState('C:/dock-release').ready, false, 'explicit purge removes the cached snapshot');
  // Bounded LRU evicts oldest unpinned entries beyond maxEntries (64) while keeping pinned entries.
  const pinned = retainDockGitState('C:/dock-lru-pinned');
  await requestDockGitState('C:/dock-lru-pinned');
  await requestDockGitState('C:/dock-lru-old');
  for (let i = 0; i < 70; i += 1) await requestDockGitState(`C:/dock-lru-${i}`);
  assert.equal(readCachedDockGitState('C:/dock-lru-pinned').ready, true, 'pinned viewer stays resident');
  assert.equal(readCachedDockGitState('C:/dock-lru-old').ready, false, 'oldest unpinned entry was evicted by LRU');
  pinned();
  assert.ok(view);
});

test('session-changes-patch stays pinned while active, releases when hidden on reclaim, and refetches on re-show with the same selectedId', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const bigPatch = `@@ -1 +1 @@\n+${'P'.repeat(60_000)}\n`;
  let diffReads = 0;
  const view = mount(t, {
    gitStatus: async () => ({ repository: true, root: 'C:/patch-reclaim', files: [] }),
    gitReview: async () => ({
      repository: true,
      root: 'C:/patch-reclaim',
      base: 'HEAD',
      files: [{ path: 'a.ts', status: 'M', additions: 1, deletions: 0, untracked: false, revision: 'r1' }],
    }),
    gitReviewDiff: async () => {
      diffReads += 1;
      return bigPatch;
    },
  });
  let state = null;
  let patched = null;
  function Probe({ selectedId }) {
    state = useSessionChanges({ cwd: 'C:/patch-reclaim', sessionId: 's-patch', active: true });
    const { withPatch } = useSessionChangePatches({
      cwd: 'C:/patch-reclaim',
      sessionId: 's-patch',
      rows: state.rows,
      selectedId,
    });
    patched = state.rows[0] ? withPatch(state.rows[0]) : null;
    return null;
  }
  const render = (surfaceActive, selectedId = 'a.ts') =>
    act(async () =>
      view.root.render(h(SurfaceActiveContext.Provider, { value: surfaceActive }, h(Probe, { selectedId })))
    );
  setSessionChangesSource('uncommitted');
  _runIdleReclaimForTest();
  enforceRendererCacheBudget(0);
  const before = totalBudgetedChars();
  await render(true);
  await view.settle(150);
  assert.equal(diffReads, 1);
  assert.ok(patched?.parts?.length > 0);
  assert.ok(totalBudgetedChars() - before >= 60_000, 'patch text is held in the shared budget');

  // Active mounted pane's patch stays pinned through budget pressure and idle reclaim.
  enforceRendererCacheBudget(0);
  _runIdleReclaimForTest();
  assert.ok(totalBudgetedChars() - before >= 60_000, 'active mounted patch stays pinned');
  assert.equal(patched?.patchPending, undefined);

  // Hiding the retained pane unpins its patch so idle reclaim drops it.
  await render(false);
  _runIdleReclaimForTest();
  assert.ok(totalBudgetedChars() - before < 60_000, 'idle reclaim clears hidden pane patches');

  // Returning to the pane with the SAME selectedId re-fetches immediately instead of staying on "Loading diff…".
  await render(true);
  await view.settle(150);
  assert.equal(diffReads, 2, 're-showing with the same selectedId re-fetches the reclaimed patch');
  assert.ok(patched?.parts?.length > 0);
  assert.equal(patched?.patchPending, undefined);
  await act(async () => view.root.render(null));
});

test('in-flight non-session read settling during transient unmount stays cached for remount and updates if the repo root moves', async (t) => {
  const deferred = Promise.withResolvers();
  let reviewCalls = 0;
  const view = mount(t, {
    gitStatus: async () => ({ repository: true, root: 'C:/repo-root', files: [] }),
    gitReview: async () => {
      reviewCalls += 1;
      if (reviewCalls === 1) return deferred.promise;
      return {
        repository: true,
        root: 'C:/repo-root',
        base: 'HEAD',
        files: [{ path: 'x.ts', status: 'M', additions: 1, deletions: 0, untracked: false, revision: 'r1' }],
      };
    },
  });
  let seen = null;
  function Probe({ cwd }) {
    seen = useSessionChanges({ cwd, sessionId: 's-unmount', active: true });
    return null;
  }
  // 1. In-flight read settling while hidden stays in LRU so remount paints immediately and revalidates in place.
  setSessionChangesSource('uncommitted');
  await act(async () => view.root.render(h(Probe, { cwd: 'C:/repo-root/sub-a' })));
  assert.equal(reviewCalls, 1);
  await act(async () => view.root.render(null));
  deferred.resolve({
    repository: true,
    root: 'C:/repo-root',
    base: 'HEAD',
    files: [{ path: 'stale.ts', status: 'M', additions: 1, deletions: 0, untracked: false, revision: 'r0' }],
  });
  await view.settle();
  const initialReady = [];
  function ProbeCheck({ cwd }) {
    const state = useSessionChanges({ cwd, sessionId: 's-unmount', active: true });
    initialReady.push(state.ready);
    seen = state;
    return null;
  }
  await act(async () => view.root.render(h(ProbeCheck, { cwd: 'C:/repo-root/sub-a' })));
  assert.equal(initialReady[0], true, 'settled read is cached for instant paint on remount');
  await view.settle();
  assert.equal(seen.ready, true);
  assert.deepEqual(
    seen.rows.map((r) => r.path),
    ['x.ts'],
    'remount revalidated in place'
  );

  // 2. When the same subdirectory later resolves to a new repository root, revalidation updates to the new root.
  setSessionChangesSource('session');
  await view.settle();
  await act(async () => view.root.render(null));
  await view.settle();

  setSessionChangesSource('uncommitted');
  let rootChecked = '';
  view.window.mixdogDesktop = {
    gitStatus: async () => ({ repository: true, root: 'C:/repo-root-new', files: [] }),
    gitReview: async () => ({
      repository: true,
      root: 'C:/repo-root-new',
      base: 'HEAD',
      files: [{ path: 'fresh.ts', status: 'A', additions: 1, deletions: 0, untracked: false, revision: 'r2' }],
    }),
  };
  function ProbeFresh() {
    const state = useSessionChanges({ cwd: 'C:/repo-root/sub-a', sessionId: 's-unmount-2', active: true });
    rootChecked = state.rows.map((r) => r.path).join(',');
    return null;
  }
  await act(async () => view.root.render(h(ProbeFresh)));
  await view.settle();
  assert.equal(rootChecked, 'fresh.ts');
  await act(async () => view.root.render(null));
});

test('useSessionChangesSettled exits settling in a parent when a child resolves a non-Git session diff', async (t) => {
  const cwd = 'C:/non-git-settle';
  const sessionId = 's-non-git-settle';
  const diffGate = Promise.withResolvers();
  let diffCalls = 0;
  const view = mount(t, {
    gitStatus: async () => ({ repository: false, root: '', files: [] }),
    gitReview: async () => ({ repository: false, root: '', base: 'HEAD', files: [] }),
    invokeCapability: async ({ capability }) => {
      if (capability !== 'getSessionReviewDiff') return { value: null };
      diffCalls += 1;
      return diffGate.promise;
    },
  });
  setSessionChangesSource('uncommitted');
  const settledHistory = [];
  function Child() {
    useSessionChanges({ cwd, sessionId, active: true });
    return null;
  }
  function Parent() {
    const settled = useSessionChangesSettled(cwd, sessionId, true);
    settledHistory.push(settled);
    return h(Child);
  }
  await act(async () => view.root.render(h(Parent)));
  await view.settle();
  assert.equal(diffCalls, 1, 'child started the non-Git session diff read');
  assert.equal(settledHistory.at(-1), false, 'parent stays settling until non-Git session diff resolves');
  await act(async () => {
    diffGate.resolve({
      value: { supported: true, files: [sessionFile('notes.md')], patch: sessionPatch('notes.md', 'hi') },
    });
  });
  await view.settle();
  assert.equal(settledHistory.at(-1), true, 'parent re-renders and exits settling once non-Git session diff lands');
  await act(async () => view.root.render(null));
});

test('dockGitCache clamps measure for large status payloads (>16,384 files) and removeProject purges its entry', async (t) => {
  const projectPath = 'C:/huge-repo-dock-git';
  let statusCalls = 0;
  const bigFiles = Array.from({ length: 17_000 }, (_, index) => ({
    path: `src/file-${index}.ts`,
    status: 'M',
  }));
  const view = mount(t, {
    gitStatus: async () => {
      statusCalls += 1;
      return { repository: true, root: projectPath, files: bigFiles };
    },
    removeProject: async () => {},
  });
  const { prewarmUtilityDockGitState, readCachedDockGitState, requestDockGitState, useDockGitReady } = await import(
    './utility-dock-git-state.ts'
  );
  const { createProjectActions } = await import('./app-project-actions.ts');
  let dockReady = false;
  function ReadyProbe() {
    dockReady = useDockGitReady(projectPath);
    return null;
  }
  await act(async () => view.root.render(h(ReadyProbe)));
  assert.equal(dockReady, false);
  await act(async () => {
    await requestDockGitState(projectPath);
  });
  assert.equal(statusCalls, 1);
  assert.equal(readCachedDockGitState(projectPath).ready, true, 'large status payload is retained in dockGitCache');
  assert.equal(dockReady, true, 'useDockGitReady flips true for large status payload');
  await act(async () => {
    await prewarmUtilityDockGitState(projectPath);
  });
  assert.equal(statusCalls, 1, 'prewarm reuses cached large payload instead of re-fetching');

  const actions = createProjectActions({
    projects: [],
    invoke: async (fn) => {
      await fn();
    },
    applySnapshot: () => {},
    activateSelection: () => {},
    synchronizeActualHost: async () => {},
    closeSidebarForNavigation: () => {},
    refreshProjects: async () => [],
    refreshSessionsBestEffort: () => {},
    beginNavigation: () => {},
  });
  await act(async () => {
    await actions.removeProject(projectPath);
  });
  assert.equal(readCachedDockGitState(projectPath).ready, false, 'removeProject purges the cached dock Git state');
  assert.equal(dockReady, false, 'useDockGitReady updates after removeProject purge');
  await act(async () => view.root.render(null));
});

for (const release of ['session close', 'idle reclaim']) {
  test(`an unread Changes patch arriving after ${release} does not refill the cache`, async (t) => {
    t.mock.timers.enable({ apis: ['setTimeout'] });
    const sessionId = `late-patch-${release}`;
    const answer = Promise.withResolvers();
    const calls = [];
    const view = mount(t, {
      invokeCapability: ({ capability }) => {
        calls.push(capability);
        return answer.promise;
      },
    });
    const rows = [{ ...sessionFile('big.ts'), id: 'big.ts', oldPath: '', parts: [], patchOmitted: true }];
    function Pane() {
      useSessionChangePatches({ sessionId, rows, selectedId: 'big.ts' });
      return null;
    }
    await act(async () => view.root.render(h(SurfaceActiveContext.Provider, { value: true }, h(Pane))));
    assert.deepEqual(calls, ['getSessionReviewFilePatch']);
    await act(async () => view.root.render(null));
    if (release === 'session close') purgeSessionChanges(sessionId);
    else _runIdleReclaimForTest();
    const before = totalBudgetedChars();
    await act(async () => answer.resolve({ value: { patch: sessionPatch('big.ts', 'x'.repeat(65_536)) } }));
    t.mock.timers.runAll();
    assert.equal(totalBudgetedChars() - before, 0);
  });
}

test('purgeSessionChanges notifies patch listeners when session-diff patches are removed', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const cwd = 'C:/purge-patch-notify';
  const sessionId = 's-purge-patch';
  const view = mount(t, {
    gitStatus: async () => ({ repository: false, root: '', files: [] }),
    gitReview: async () => ({ repository: false, root: '', base: 'HEAD', files: [] }),
    invokeCapability: async ({ capability }) => {
      if (capability === 'getSessionReviewDiff') {
        return {
          value: {
            supported: true,
            files: [{ ...sessionFile('big.ts'), patchOmitted: true, reason: 'too_large' }],
            patch: '',
          },
        };
      }
      if (capability === 'getSessionReviewFilePatch') {
        return { value: { patch: sessionPatch('big.ts', 'hello'), tooLarge: false } };
      }
      return { value: null };
    },
  });
  setSessionChangesSource('uncommitted');
  let patchedRow = null;
  let renders = 0;
  function PatchProbe() {
    renders += 1;
    const state = useSessionChanges({ cwd, sessionId, active: true });
    const { withPatch } = useSessionChangePatches({
      cwd,
      sessionId,
      diff: state.diff,
      rows: state.rows,
      selectedId: state.rows[0]?.id ?? 'big.ts',
    });
    patchedRow = state.rows[0] ? withPatch(state.rows[0]) : null;
    return null;
  }
  await act(async () => view.root.render(h(SurfaceActiveContext.Provider, { value: true }, h(PatchProbe))));
  await view.settle(200);
  await view.settle(200);
  await view.settle(200);
  assert.ok(patchedRow?.parts?.length > 0, 'omitted session-diff patch landed in patches cache');
  const rendersBeforePurge = renders;
  await act(async () => purgeSessionChanges(sessionId));
  assert.ok(renders > rendersBeforePurge, 'purgeSessionChanges bumped patchVersion and notified patchListeners');
  await act(async () => view.root.render(null));
});
