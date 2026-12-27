import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { DESKTOP_IPC } from '../shared/contract-ipc.ts';
import { createRendererCache, registerRendererCacheIpc } from './ipc-renderer-cache.ts';

function profile(t) {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-renderer-cache-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}
const unexpectedFailure = (stage, error) => assert.fail(`unexpected ${stage} failure: ${error}`);

test('a burst reaches the disk once per interval, and closing the window inside the interval still saves it', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const dir = profile(t);
  const path = join(dir, 'catalog.json');
  let asyncWrites = 0;
  const cache = createRendererCache(path, unexpectedFailure, {
    async writeAsync(filePath, text) {
      asyncWrites += 1;
      writeFileSync(filePath, text, 'utf8');
      return true;
    },
  });
  const { write, dispose } = harness({ 'session-catalog': cache, 'transcript-row-heights-v2': cache });
  for (let i = 1; i <= 20; i += 1) {
    write('session-catalog', `v${i}`);
    t.mock.timers.tick(200);
  }
  assert.equal(asyncWrites, 0, 'nothing written inside the interval');
  write('session-catalog', 'final');
  dispose();
  assert.equal(readFileSync(path, 'utf8'), 'final', 'a quit inside the interval persists the latest text');
  t.mock.timers.tick(5_000);
  assert.equal(asyncWrites, 0);
});

test('hiding the window writes pending caches without waiting for the interval', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const path = join(profile(t), 'hidden.json');
  const written = [];
  const cache = createRendererCache(path, unexpectedFailure, {
    async writeAsync(_filePath, text) {
      written.push(text);
      return true;
    },
  });
  const { window, write, dispose } = harness({ 'session-catalog': cache });
  write('session-catalog', 'rows');
  await Promise.resolve();
  assert.deepEqual(written, [], 'nothing written before the interval');
  window.emit('hide');
  await Promise.resolve();
  await Promise.resolve();
  assert.deepEqual(written, ['rows']);
  dispose();
  assert.equal(window.listenerCount('hide'), 0);
});

test('after a failed write the same text is written again', async (t) => {
  const path = join(profile(t), 'retry.json');
  const failures = [];
  let fail = true;
  const cache = createRendererCache(path, (stage) => failures.push(stage), {
    async writeAsync(filePath, text) {
      if (fail) throw new Error('disk full');
      writeFileSync(filePath, text, 'utf8');
      return true;
    },
  });
  cache.write('rows');
  await cache.flush();
  assert.deepEqual(failures, ['write']);
  fail = false;
  cache.write('rows');
  await cache.flush();
  assert.equal(readFileSync(path, 'utf8'), 'rows');
});

test('save synchronously flushes dirty pending writes on shutdown', async (t) => {
  const path = join(profile(t), 'shutdown.json');
  const cache = createRendererCache(path, unexpectedFailure);
  cache.write('final');
  cache.save();
  assert.equal(readFileSync(path, 'utf8'), 'final', 'save flushes pending dirty text synchronously');
  await cache.flush();
  rmSync(path);
  assert.equal(cache.read(), null, 'nothing remains held after synchronous shutdown flush');
});

test('a file that cannot be read or written is reported, and failed writes hold nothing', async (t) => {
  const dir = profile(t);
  const failures = [];
  // A directory where the file belongs cannot be read as one.
  const unreadable = createRendererCache(dir, (stage) => failures.push(stage));
  assert.equal(unreadable.read(), null);
  // A file where the profile directory belongs: nothing can be created in it.
  writeFileSync(join(dir, 'blocker'), 'x');
  const unwritable = createRendererCache(join(dir, 'blocker', 'cache.json'), (stage) => failures.push(stage));
  unwritable.write('held');
  await unwritable.flush();
  unwritable.save();
  assert.deepEqual(failures, ['read', 'write']);
  assert.equal(unwritable.read(), null);
});

/** A window's page and other senders over the caches' IPC. */
function harness(caches) {
  const ipc = new EventEmitter();
  const mainFrame = { name: 'main' };
  const window = Object.assign(new EventEmitter(), { webContents: { mainFrame } });
  const dispose = registerRendererCacheIpc({ window, ipcMain: ipc, caches });
  const own = () => ({ sender: window.webContents, senderFrame: mainFrame });
  const read = (name, event = own()) => {
    ipc.emit(DESKTOP_IPC.readRendererCache, event, name);
    return event.returnValue;
  };
  const write = (name, text, event = own()) => ipc.emit(DESKTOP_IPC.writeRendererCache, event, name, text);
  return { ipc, window, dispose, read, write };
}

test('late in-flight async write cannot leave stale data over a newer sync save', async (t) => {
  const path = join(profile(t), 'race.json');
  const syncOpts = [];
  let releaseFirstAsync;
  let firstAsyncStarted;
  const firstStarted = new Promise((resolve) => (firstAsyncStarted = resolve));
  let asyncCalls = 0;

  const cache = createRendererCache(path, unexpectedFailure, {
    intervalMs: 0,
    async writeAsync(filePath, text) {
      asyncCalls += 1;
      if (asyncCalls === 1) {
        firstAsyncStarted();
        await new Promise((resolve) => (releaseFirstAsync = resolve));
      }
      writeFileSync(filePath, text, 'utf8');
      return true;
    },
    writeSync(filePath, text, opts) {
      syncOpts.push(opts);
      writeFileSync(filePath, text, 'utf8');
      return true;
    },
  });

  // Start async write for T1 and hold it in flight. The interval's timer keeps no process alive, so the flush starts it.
  cache.write('T1');
  void cache.flush();
  await firstStarted;

  // Queue newer T2 and flush synchronously on shutdown/close.
  cache.write('T2');
  cache.save();
  assert.equal(readFileSync(path, 'utf8'), 'T2', 'sync save immediately persists T2');
  assert.equal(cache.read(), 'T2', 'read returns T2 while stale T1 is still in flight');
  assert.ok(Array.isArray(syncOpts[0]?.backoffs) && syncOpts[0].backoffs.length > 0, 'sync save uses retry backoffs');

  // Stale T1 finishes late and renames over the file; drain must reconcile back to T2.
  releaseFirstAsync();
  await cache.flush();
  assert.equal(readFileSync(path, 'utf8'), 'T2', 'disk ends with T2 after stale T1 finishes');
  rmSync(path);
  assert.equal(cache.read(), null, 'nothing remains retained in memory after reconciliation');
});
