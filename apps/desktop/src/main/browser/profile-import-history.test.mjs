import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { registerHooks } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url: 'data:text/javascript,export const app={isPackaged:false},safeStorage={};export const session={},BrowserWindow={};',
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});

const { BrowserProfileImportService } = await import('./profile-import.ts');
const {
  clearImportedHistoryCacheForTesting,
  configureImportedHistoryCacheForTesting,
  getImportedHistoryCacheStateForTesting,
} = await import('./profile-import-history.ts');

function tempDir(t) {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-history-cache-'));
  t.after(() => {
    clearImportedHistoryCacheForTesting();
    rmSync(dir, { recursive: true, force: true });
  });
  return dir;
}

function createService(userDataDirectory) {
  return new BrowserProfileImportService({ userDataDirectory, temporaryDirectory: tmpdir() });
}

function createControlledTimers() {
  let nextId = 1;
  const scheduled = new Map();
  return {
    scheduled,
    setTimeout(fn, ms) {
      const id = nextId++;
      const handle = {
        id,
        ms,
        fn,
        unreffed: false,
        unref() {
          this.unreffed = true;
          return this;
        },
      };
      scheduled.set(id, handle);
      return handle;
    },
    clearTimeout(handle) {
      if (handle && typeof handle === 'object') scheduled.delete(handle.id);
    },
    fireAll() {
      const entries = [...scheduled.values()];
      scheduled.clear();
      for (const entry of entries) entry.fn();
    },
  };
}

function writeHistory(dir, entries) {
  const file = join(dir, 'browser-imported-history.json');
  writeFileSync(file, `${JSON.stringify(entries)}\n`, 'utf8');
  return file;
}

test('repeated and concurrent searchHistory calls parse the file once while unchanged', async (t) => {
  const dir = tempDir(t);
  const historyFile = writeHistory(dir, [
    { url: 'https://newest.example.com/docs', title: 'Newest Alpha Docs', lastVisitAt: 300, visitCount: 5 },
    { url: 'https://middle.example.com/alpha', title: 'Middle Entry', lastVisitAt: 200, visitCount: 2 },
    { url: 'https://oldest.example.com/beta', title: 'Oldest Beta Alpha', lastVisitAt: 100, visitCount: 1 },
  ]);

  let readCount = 0;
  let parseCount = 0;
  const timers = createControlledTimers();
  const restore = configureImportedHistoryCacheForTesting({
    readFile: async (path, encoding) => {
      readCount += 1;
      return readFile(path, encoding);
    },
    parseJson: (raw) => {
      parseCount += 1;
      return JSON.parse(raw);
    },
    setTimeout: timers.setTimeout,
    clearTimeout: timers.clearTimeout,
  });
  t.after(restore);

  const service = createService(dir);

  // Concurrent cold reads coalesce into a single disk read and JSON.parse.
  const [alphaResults, betaResults] = await Promise.all([
    service.searchHistory('ALPHA'),
    service.searchHistory('beta'),
  ]);
  assert.equal(readCount, 1);
  assert.equal(parseCount, 1);
  assert.deepEqual(
    alphaResults.map((entry) => entry.url),
    ['https://newest.example.com/docs', 'https://middle.example.com/alpha', 'https://oldest.example.com/beta']
  );
  assert.deepEqual(
    betaResults.map((entry) => entry.url),
    ['https://oldest.example.com/beta']
  );

  // Subsequent keystrokes reuse the cached array and honor limits.
  const limited = await service.searchHistory('alpha', 2);
  assert.equal(readCount, 1);
  assert.equal(parseCount, 1);
  assert.deepEqual(
    limited.map((entry) => entry.url),
    ['https://newest.example.com/docs', 'https://middle.example.com/alpha']
  );
  assert.equal(getImportedHistoryCacheStateForTesting(historyFile).hasCached, true);
});

test('external file modification invalidates and reloads, and corrupt or missing files never serve stale cache', async (t) => {
  const dir = tempDir(t);
  const historyFile = writeHistory(dir, [
    { url: 'https://v1.example.com/one', title: 'Version One', lastVisitAt: 100, visitCount: 1 },
  ]);

  let parseCount = 0;
  const timers = createControlledTimers();
  const restore = configureImportedHistoryCacheForTesting({
    parseJson: (raw) => {
      parseCount += 1;
      return JSON.parse(raw);
    },
    setTimeout: timers.setTimeout,
    clearTimeout: timers.clearTimeout,
  });
  t.after(restore);

  const service = createService(dir);
  assert.deepEqual(
    (await service.searchHistory('version')).map((entry) => entry.url),
    ['https://v1.example.com/one']
  );
  assert.equal(parseCount, 1);

  // Externally replace the file with different content and a newer timestamp.
  writeHistory(dir, [
    { url: 'https://v2.example.com/two', title: 'Version Two Updated', lastVisitAt: 200, visitCount: 3 },
  ]);
  const future = new Date(Date.now() + 5_000);
  utimesSync(historyFile, future, future);

  assert.deepEqual(
    (await service.searchHistory('version')).map((entry) => entry.url),
    ['https://v2.example.com/two']
  );
  assert.equal(parseCount, 2);

  // Corrupt replacement must return [] and clear cached entries rather than serving stale v2 data.
  writeFileSync(historyFile, '{not valid json', 'utf8');
  const later = new Date(Date.now() + 10_000);
  utimesSync(historyFile, later, later);
  assert.deepEqual(await service.searchHistory('version'), []);
  assert.equal(getImportedHistoryCacheStateForTesting(historyFile).hasCached, false);

  // Missing file also returns [] without serving stale data.
  writeHistory(dir, [{ url: 'https://v3.example.com/three', title: 'Version Three', lastVisitAt: 300, visitCount: 1 }]);
  const latest = new Date(Date.now() + 15_000);
  utimesSync(historyFile, latest, latest);
  assert.equal((await service.searchHistory('three')).length, 1);
  rmSync(historyFile, { force: true });
  assert.deepEqual(await service.searchHistory('three'), []);
  assert.equal(getImportedHistoryCacheStateForTesting(historyFile).hasCached, false);
});

test('a read of a removed history file cannot bring its old visits back after a missing-file search', async (t) => {
  const dir = tempDir(t);
  const file = writeHistory(dir, [
    { url: 'https://old.example.com/', title: 'Old visit', lastVisitAt: 100, visitCount: 1 },
  ]);
  const started = Promise.withResolvers();
  const finish = Promise.withResolvers();
  t.after(configureImportedHistoryCacheForTesting({
    readFile: async (path) => {
      const data = await readFile(path, 'utf8');
      started.resolve();
      await finish.promise;
      return data;
    },
  }));
  const service = createService(dir);
  const pending = service.searchHistory('old');
  await started.promise;
  rmSync(file);
  assert.deepEqual(await service.searchHistory('old'), []);
  finish.resolve();
  const late = await pending;
  assert.equal(getImportedHistoryCacheStateForTesting(file).hasCached, false);
  assert.deepEqual(late, []);
});

test('clearImportedData racing an in-flight read neither populates the cache nor returns deleted entries', async (t) => {
  const dir = tempDir(t);
  const historyFile = writeHistory(dir, [
    { url: 'https://private.example.com/secret', title: 'Private Secret', lastVisitAt: 500, visitCount: 1 },
  ]);
  const savedPayload = await readFile(historyFile, 'utf8');

  let releaseRead;
  let readStartedResolve;
  const readStarted = new Promise((resolve) => {
    readStartedResolve = resolve;
  });
  const readGate = new Promise((resolve) => {
    releaseRead = resolve;
  });

  const timers = createControlledTimers();
  const restore = configureImportedHistoryCacheForTesting({
    readFile: async () => {
      readStartedResolve();
      await readGate;
      return savedPayload;
    },
    setTimeout: timers.setTimeout,
    clearTimeout: timers.clearTimeout,
  });
  t.after(restore);

  const service = createService(dir);
  const firstSearch = service.searchHistory('secret');
  const coalescedSearch = service.searchHistory('private');
  await readStarted;

  // Clear runs while both searches are waiting on the old file read.
  await service.clearImportedData();

  // Release the stale disk read after deletion completed.
  releaseRead();

  assert.deepEqual(await firstSearch, []);
  assert.deepEqual(await coalescedSearch, []);
  const state = getImportedHistoryCacheStateForTesting(historyFile);
  assert.equal(state.hasCached, false);
  assert.equal(state.hasInFlight, false);
  assert.equal(timers.scheduled.size, 0);

  // Follow-up search also sees empty history.
  assert.deepEqual(await service.searchHistory('secret'), []);
});

test('idle timer releases the cached array and the next search reloads from disk', async (t) => {
  const dir = tempDir(t);
  const historyFile = writeHistory(dir, [
    { url: 'https://idle.example.com/page', title: 'Idle Page', lastVisitAt: 400, visitCount: 2 },
  ]);

  let parseCount = 0;
  const timers = createControlledTimers();
  const restore = configureImportedHistoryCacheForTesting({
    idleMs: 60_000,
    parseJson: (raw) => {
      parseCount += 1;
      return JSON.parse(raw);
    },
    setTimeout: timers.setTimeout,
    clearTimeout: timers.clearTimeout,
  });
  t.after(restore);

  const service = createService(dir);
  assert.equal((await service.searchHistory('idle')).length, 1);
  assert.equal(parseCount, 1);
  assert.equal(getImportedHistoryCacheStateForTesting(historyFile).hasCached, true);
  assert.equal(timers.scheduled.size, 1);
  const [idleHandle] = [...timers.scheduled.values()];
  assert.equal(idleHandle.ms, 60_000);
  assert.equal(idleHandle.unreffed, true);

  // Trigger idle eviction.
  timers.fireAll();
  assert.equal(getImportedHistoryCacheStateForTesting(historyFile).hasCached, false);
  assert.equal(getImportedHistoryCacheStateForTesting(historyFile).hasIdleTimer, false);

  // Next search reloads cleanly from disk.
  assert.equal((await service.searchHistory('idle')).length, 1);
  assert.equal(parseCount, 2);
  assert.equal(getImportedHistoryCacheStateForTesting(historyFile).hasCached, true);
});
