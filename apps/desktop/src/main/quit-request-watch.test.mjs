import assert from 'node:assert/strict';
import test from 'node:test';
import { watchQuitRequest } from './quit-request-watch.ts';

const PATH = 'C:\\profile\\quit-request';
const settle = () => new Promise((resolve) => setImmediate(resolve));

function missing() {
  return Object.assign(new Error('ENOENT'), { code: 'ENOENT' });
}

function unwatchable() {
  throw new Error('no watch');
}

function startWatch(
  t,
  { readText, remove = async () => {}, watchDirectory = unwatchable, folderIdentity = async () => 'folder' }
) {
  t.mock.timers.enable({ apis: ['setInterval'] });
  const quits = [];
  const stop = watchQuitRequest({
    path: PATH,
    pid: 42,
    onQuit: (releasesCore) => quits.push(releasesCore),
    readText,
    remove,
    watchDirectory,
    folderIdentity,
  });
  t.after(stop);
  const beat = async () => {
    t.mock.timers.tick(150);
    await settle();
  };
  return { quits, beat, stop };
}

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

test('with its folder watched, the file is read only once something is reported there', async (t) => {
  let content = null;
  let reads = 0;
  let report;
  const { quits, beat } = startWatch(t, {
    readText: async () => {
      reads += 1;
      if (content === null) throw missing();
      return content;
    },
    watchDirectory: (_directory, onName) => {
      report = onName;
      return { close() {} };
    },
  });
  await beat();
  await beat();
  await beat();
  assert.equal(reads, 1, 'nothing is read while nothing is reported');
  content = '42';
  report(null);
  await beat();
  await beat();
  assert.deepEqual(quits, [false]);
});

test('a watch that tells nothing is set anew and loses no request: its folder replaced, or the watch closed', async (t) => {
  let content = null;
  let folder = 'first';
  const watches = [];
  const { quits, beat } = startWatch(t, {
    readText: async () => {
      if (content === null) throw missing();
      return content;
    },
    watchDirectory: (_directory, _onName, onEnd) => {
      watches.push(onEnd);
      return { close() {} };
    },
    folderIdentity: async () => folder,
  });
  const slowBeat = async () => {
    t.mock.timers.tick(5_000);
    await settle();
  };
  await slowBeat();
  await beat();
  const standing = watches.length;
  folder = 'second';
  await slowBeat();
  assert.equal(watches.length, standing + 1);
  watches.at(-1)();
  await slowBeat();
  assert.equal(watches.length, standing + 2);
  await beat();
  content = '42';
  await slowBeat();
  await beat();
  await beat();
  assert.deepEqual(quits, [false]);
});
