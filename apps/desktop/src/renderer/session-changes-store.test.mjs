import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import {
  purgeSessionChanges,
  setSessionChangesSource,
  useSessionChangePatches,
  useSessionChanges,
} from './session-changes-store.ts';
import { defaultSessionLaneStore } from './session-lane-store.ts';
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

test('git-changed re-reads at once, with no timer holding it back', async (t) => {
  const { view, evidence, states, render, gitChanged } = mountEvidence(t, 'at-once');
  await render();
  await view.settle();
  await render();
  await view.settle(20_000);
  assert.equal(evidence.reads, 1, 're-renders and time alone read nothing');
  evidence.files = [reviewFile('a.ts'), reviewFile('b.ts', 0, 4)];
  await gitChanged();
  await view.settle();
  assert.equal(evidence.reads, 2);
  assert.deepEqual(
    states.a.rows.map((row) => row.path),
    ['a.ts', 'b.ts']
  );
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

test('without a publication revision, a tool completing before the last transcript item still refreshes the session diff', async (t) => {
  let reads = 0;
  const view = mount(t, {
    invokeCapability: async ({ capability }) => {
      if (capability !== 'getSessionReviewDiff') return { value: null };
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
  const checkout = (branch) =>
    act(async () => {
      // A lane tells its readers in a frame.
      const told = Promise.withResolvers();
      const off = defaultSessionLaneStore.subscribe(session, told.resolve);
      defaultSessionLaneStore.apply({
        sessionId: session,
        snapshot: {
          sessionId: session,
          items: [],
          // The core writes the same folder with Windows separators.
          workspace: { cwd: 'C:\\work\\switched', projectPath: cwd, repoCommonDir: `${cwd}/.git`, branch },
        },
      });
      await told.promise;
      off();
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
    // No reader is told of nothing: this only lets a frame pass.
    await new Promise((resolve) => setTimeout(resolve, 40));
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
