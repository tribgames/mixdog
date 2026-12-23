import assert from 'node:assert/strict';
import { existsSync, mkdirSync, readdirSync, realpathSync, rmSync, unlinkSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

import { createVisualizeParkStore } from './park-store.ts';
import { makeTempRoot } from './test-fixtures/temp-root.mjs';

test('park store clears stale crash files on startup and removes parked JSON files on dispose', async () => {
  const root = makeTempRoot('mixdog-vis-park-clean-');
  const parkedDir = join(root, 'parked');
  mkdirSync(parkedDir, { recursive: true });
  const staleFile = join(parkedDir, 'stale-from-crash.json');
  writeFileSync(staleFile, '{"stale":true}', 'utf8');

  const store = createVisualizeParkStore(parkedDir);
  try {
    await store.settled();
    assert.equal(existsSync(staleFile), false, 'stale parked JSON file from prior crash is cleared on startup');

    await store.save('s1', { active: null, counter: 1, history: [], tabs: [] });
    const created = readdirSync(parkedDir).filter((name) => name.endsWith('.json'));
    assert.equal(created.length, 1, 'saved session wrote one parked JSON file');

    store.dispose();
    await store.settled();
    assert.deepEqual(
      readdirSync(parkedDir).filter((name) => name.endsWith('.json')),
      [],
      'dispose removes parked JSON files even in a persistent directory'
    );
  } finally {
    store.dispose();
  }
});

test('park-store keeps file tracked after transient remove failure so dispose cleans it up once unlocked', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-park-transient-remove-'));
  const parkDir = join(root, 'parked');
  const store = createVisualizeParkStore(parkDir);
  try {
    await store.save('s1', {
      active: 'v1',
      counter: 1,
      cwd: root,
      history: [],
      tabs: [],
    });
    const [fileName] = readdirSync(parkDir);
    assert.ok(fileName);
    const jsonPath = join(parkDir, fileName);

    // Replace the file with a directory so non-recursive rm(target, { force: true }) fails with EPERM/EISDIR.
    unlinkSync(jsonPath);
    mkdirSync(jsonPath);
    await store.remove('s1');
    assert.equal(existsSync(jsonPath), true, 'simulated transient delete obstacle prevented removal');

    // Release obstacle and restore regular file at the tracked path; dispose() must still retry and remove it.
    rmSync(jsonPath, { recursive: true, force: true });
    writeFileSync(jsonPath, '{"still":"tracked"}', 'utf8');
    assert.equal(existsSync(jsonPath), true);

    store.dispose();
    await store.settled();
    assert.equal(
      existsSync(jsonPath),
      false,
      'dispose retried and removed file after earlier transient remove failure'
    );
  } finally {
    store.dispose();
    await store.settled();
  }
});

test('park-store keeps tracked path after failed overwrite save so dispose still removes it once unlocked', async () => {
  const root = realpathSync(makeTempRoot('mixdog-vis-park-overwrite-fail-'));
  const parkDir = join(root, 'parked');
  const store = createVisualizeParkStore(parkDir);
  try {
    await store.save('s1', {
      active: 'v1',
      counter: 1,
      cwd: root,
      history: [],
      tabs: [],
    });
    const [fileName] = readdirSync(parkDir);
    assert.ok(fileName);
    const jsonPath = join(parkDir, fileName);

    // Replace with a directory so both remove() and an overwrite save() fail while the path is already tracked.
    unlinkSync(jsonPath);
    mkdirSync(jsonPath);
    await store.remove('s1');
    await assert.rejects(() =>
      store.save('s1', {
        active: 'v1',
        counter: 2,
        cwd: root,
        history: [],
        tabs: [],
      })
    );

    // Restore a regular file at the tracked path and ensure dispose() still deletes it.
    rmSync(jsonPath, { recursive: true, force: true });
    writeFileSync(jsonPath, '{"still":"tracked-after-overwrite-error"}', 'utf8');
    assert.equal(existsSync(jsonPath), true);

    store.dispose();
    await store.settled();
    assert.equal(
      existsSync(jsonPath),
      false,
      'dispose deleted tracked file even after an earlier failed overwrite save'
    );
  } finally {
    store.dispose();
    await store.settled();
  }
});

test('park-store dispose racing with save mkdir or transient EBUSY on post-write rm leaves no orphaned json', async () => {
  const { mkdir: fsMkdir, rm: fsRm, writeFile: fsWriteFile } = await import('node:fs/promises');
  const root = realpathSync(makeTempRoot('mixdog-vis-park-dispose-race-'));
  const emptySession = { active: null, counter: 1, cwd: root, history: [], tabs: [] };

  // Case A: dispose() fires while save() awaits mkdir -> writeFile must never run.
  const dirA = join(root, 'park-a');
  let writeCalledA = false;
  let mkdirCalls = 0;
  const storeA = createVisualizeParkStore(dirA, {
    mkdir: async (path, options) => {
      mkdirCalls += 1;
      await fsMkdir(path, options);
      if (mkdirCalls === 2) storeA.dispose();
    },
    writeFile: async (path, data, encoding) => {
      writeCalledA = true;
      return fsWriteFile(path, data, encoding);
    },
  });

  // Case B: dispose() fires while save() is inside writeFile, then post-write rm fails once with EBUSY.
  const dirB = join(root, 'park-b');
  let rmFailures = 0;
  const storeB = createVisualizeParkStore(dirB, {
    writeFile: async (path, data, encoding) => {
      storeB.dispose();
      return fsWriteFile(path, data, encoding);
    },
    rm: async (path, options) => {
      if (String(path).endsWith('.json') && rmFailures === 0) {
        rmFailures += 1;
        throw Object.assign(new Error('resource busy'), { code: 'EBUSY' });
      }
      return fsRm(path, options);
    },
  });

  try {
    await storeA.save('s1', emptySession);
    await storeA.settled();
    assert.equal(writeCalledA, false, 'disposed save aborted before writeFile');
    const filesA = existsSync(dirA) ? readdirSync(dirA).filter((name) => name.endsWith('.json')) : [];
    assert.deepEqual(filesA, [], 'no orphaned JSON written after dispose during mkdir');

    await storeB.save('s1', emptySession);
    await storeB.settled();
    assert.equal(rmFailures, 1, 'simulated one transient EBUSY on post-write rm');
    const filesB = existsSync(dirB) ? readdirSync(dirB).filter((name) => name.endsWith('.json')) : [];
    assert.deepEqual(filesB, [], 'dispose cleanup sweep removed orphaned JSON after transient EBUSY');
  } finally {
    storeA.dispose();
    storeB.dispose();
    await Promise.all([storeA.settled(), storeB.settled()]);
  }
});
