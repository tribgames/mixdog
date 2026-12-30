import assert from 'node:assert/strict';
import { setImmediate as waitForTurn, setTimeout as waitForDelay } from 'node:timers/promises';
import { test } from 'node:test';
import { waitUntil } from '../main/bounded-wait.mjs';

import { createGitRefreshScheduler, watchGitRefreshEvidence } from './git-refresh-scheduler.ts';

test('git refresh scheduler stays single-flight and keeps one trailing activity run', async () => {
  const releases = [];
  let runs = 0;
  const scheduler = createGitRefreshScheduler(
    () =>
      new Promise((resolve) => {
        runs += 1;
        releases.push(resolve);
      }),
    {
      activityDebounceMs: 0,
      activityMinGapMs: 0,
    }
  );

  scheduler.resume();
  await waitForTurn();
  assert.equal(runs, 1);
  scheduler.signal();
  scheduler.signal();
  assert.equal(runs, 1);

  releases.shift()();
  // The trailing run waits out the first run's own duration, which a loaded CI host stretches.
  await waitUntil(() => runs === 2, 'the trailing run');
  assert.equal(runs, 2);

  releases.shift()();
  // No event, no run: nothing re-reads on a clock.
  await waitForDelay(50);
  assert.equal(runs, 2);
  scheduler.dispose();
});

// The installed build re-read every mounted watcher in full on any repository's push and on every focus (243 review/diff/get
// and 179 git/status calls over 1 s). A watcher reads only on evidence that names its own project.
test('a watcher re-reads only on evidence that names its own project', async () => {
  const previousWindow = globalThis.window;
  const previousDocument = globalThis.document;
  const windowTarget = new EventTarget();
  const documentTarget = new EventTarget();
  documentTarget.visibilityState = 'visible';
  const pushes = new Set();
  const fsListeners = new Set();
  const watches = [];
  let revision = 0;
  windowTarget.mixdogDesktop = {
    sections: {
      core: async () => true,
      snapshot: async () => ({ status: 'ready', entries: [] }),
      subscribe(listener) {
        pushes.add(listener);
        return () => pushes.delete(listener);
      },
      subscribeFsChanged(listener) {
        fsListeners.add(listener);
        return () => fsListeners.delete(listener);
      },
      call: async (method, params) => {
        if (method === 'fs/watch') watches.push(params);
      },
    },
  };
  globalThis.window = windowTarget;
  globalThis.document = documentTarget;
  const push = async (section, key) => {
    revision += 1;
    const entry = { section, key, revision, value: section === 'gitStatus' ? { root: key } : {} };
    for (const listener of [...pushes]) listener({ kind: 'sections', changes: [{ section, key, entry }] });
    await waitForDelay(5);
  };
  const fsChange = async (watchId) => {
    for (const listener of [...fsListeners]) listener({ watchId, changedPaths: [], kind: 'modified' });
    await waitForDelay(5);
  };
  let reads = 0;
  try {
    const stop = watchGitRefreshEvidence(
      'C:/work/repo/app',
      createGitRefreshScheduler(
        async () => {
          reads += 1;
        },
        // Which evidence reads is under test here, not the gap between reads.
        { activityMinGapMs: 0 }
      )
    );
    await waitUntil(() => reads === 1 && watches.length === 1, 'the first read and its watch');
    assert.equal(reads, 1, 'the first read');
    assert.equal(watches.length, 1, 'the project folder is watched');

    // What used to re-read every watcher: another repository's status, the key-less review tell, window focus.
    for (let round = 0; round < 3; round += 1) {
      await push('gitStatus', 'C:/work/other');
      await push('reviewDiff', null);
      windowTarget.dispatchEvent(new Event('focus'));
      await fsChange('another-watch');
    }
    assert.equal(reads, 1, 'nothing about this project: no read (was 10)');

    await push('gitStatus', 'C:/work/repo');
    await waitUntil(() => reads === 2, "the project's own repository status");
    assert.equal(reads, 2, "the project's own repository status");
    await fsChange(watches[0].watchId);
    await waitUntil(() => reads === 3, 'a change under the project folder');
    assert.equal(reads, 3, 'a change under the project folder');

    // Coming back into view reads only when evidence arrived meanwhile.
    documentTarget.visibilityState = 'hidden';
    documentTarget.dispatchEvent(new Event('visibilitychange'));
    documentTarget.visibilityState = 'visible';
    documentTarget.dispatchEvent(new Event('visibilitychange'));
    await waitForDelay(5);
    assert.equal(reads, 3, 'no change while hidden: no read');
    documentTarget.visibilityState = 'hidden';
    documentTarget.dispatchEvent(new Event('visibilitychange'));
    await fsChange(watches[0].watchId);
    assert.equal(reads, 3, 'paused while hidden');
    documentTarget.visibilityState = 'visible';
    documentTarget.dispatchEvent(new Event('visibilitychange'));
    await waitUntil(() => reads === 4, 'the read on return');
    assert.equal(reads, 4, 'the change seen while hidden is read on return');

    // What changed while the connection was lost was never told, and the reads it cut have failed.
    const link = async (status) => {
      for (const listener of [...pushes]) listener({ kind: 'status', status });
      await waitForDelay(5);
    };
    await link('reconnecting');
    assert.equal(reads, 4, 'nothing to read from yet');
    await link('ready');
    await waitUntil(() => reads === 5, 'the read on reconnect');
    assert.equal(reads, 5, 'the lost connection is back');
    await link('ready');
    assert.equal(reads, 5, 'it was never lost again');
    stop();

    // A watcher that starts without a connection: its read fails at once, or waits for the connection being opened.
    for (const waits of [false, true]) {
      await link('reconnecting');
      const opened = Promise.withResolvers();
      let started = 0;
      const stopLate = watchGitRefreshEvidence(
        'C:/work/repo/app',
        createGitRefreshScheduler(
          async () => {
            started += 1;
            if (waits) await opened.promise;
            else if (started === 1) throw new Error('offline');
          },
          { activityMinGapMs: 0 }
        )
      );
      await waitUntil(() => started === 1, 'the late watcher reading');
      assert.equal(started, 1);
      await link('ready');
      opened.resolve();
      // A read that waited is not repeated: only time shows that nothing more follows.
      if (waits) await waitForDelay(5);
      else await waitUntil(() => started === 2, 'the repeat');
      assert.equal(started, waits ? 1 : 2, waits ? 'the waiting read answers' : 'the failed first read is repeated');
      stopLate();
    }
  } finally {
    if (previousWindow === undefined) delete globalThis.window;
    else globalThis.window = previousWindow;
    if (previousDocument === undefined) delete globalThis.document;
    else globalThis.document = previousDocument;
  }
});
