import assert from 'node:assert/strict';
import test from 'node:test';
import { watchQuitRequest } from './quit-request-watch.ts';

const PATH = 'C:\\profile\\quit-request';
const settle = () => new Promise((resolve) => setImmediate(resolve));

function missing() {
  return Object.assign(new Error('ENOENT'), { code: 'ENOENT' });
}

function startWatch(t, { readText, remove = async () => {} }) {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const quits = [];
  const stop = watchQuitRequest({
    path: PATH,
    pid: 42,
    onQuit: (releasesCore) => quits.push(releasesCore),
    readText,
    remove,
  });
  t.after(stop);
  const beat = async () => {
    t.mock.timers.tick(150);
    await settle();
  };
  return { quits, beat, stop };
}

test('a quit stopped while the request is still being removed does not quit again', async (t) => {
  let removed;
  const removing = new Promise((resolve) => {
    removed = resolve;
  });
  let removeStarted = false;
  const { quits, beat, stop } = startWatch(t, {
    readText: async () => '42',
    remove: () => {
      removeStarted = true;
      return removing;
    },
  });
  await beat();
  await beat();
  assert.ok(removeStarted);
  stop();
  removed();
  await settle();
  assert.deepEqual(quits, []);
});

test('a read stuck on a frozen disk leaves the event loop running and starts no further read', async (t) => {
  const reads = [];
  const { quits, beat } = startWatch(t, {
    readText: () =>
      new Promise((resolve, reject) => {
        reads.push({ resolve, reject });
      }),
  });
  for (let i = 0; i < 20; i += 1) await beat();
  assert.equal(reads.length, 1, 'ticks while the first read waits do not pile up');

  reads[0].reject(missing());
  await settle();
  await beat();
  assert.equal(reads.length, 2, 'the next tick reads again once the disk answers');
  assert.deepEqual(quits, []);
});

test('a request is taken once two reads in a row agree, then removed before the quit', async (t) => {
  const events = [];
  let content = '';
  const { quits, beat } = startWatch(t, {
    readText: async () => {
      if (content === null) throw missing();
      return content;
    },
    remove: async (path) => {
      events.push(`remove ${path}`);
    },
  });
  content = '42';
  await beat();
  content = '42 release-core';
  await beat();
  assert.deepEqual(quits, [], 'a request read mid-write is not taken');
  await beat();
  assert.deepEqual(events, [`remove ${PATH}`]);
  assert.deepEqual(quits, [true]);
  await beat();
  assert.deepEqual(quits, [true], 'the watch ends with the quit');
});

test('a request for another app is left alone and a missing file resets the pending read', async (t) => {
  let content = '7';
  const { quits, beat } = startWatch(t, {
    readText: async () => {
      if (content === null) throw missing();
      return content;
    },
  });
  await beat();
  await beat();
  await beat();
  assert.deepEqual(quits, []);
  content = '';
  await beat();
  content = null;
  await beat();
  content = '';
  await beat();
  assert.deepEqual(quits, [], 'reads separated by a missing file do not agree');
  await beat();
  assert.deepEqual(quits, [false]);
});
