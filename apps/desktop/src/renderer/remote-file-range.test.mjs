import assert from 'node:assert/strict';
import test from 'node:test';
import { readRemoteFile, RemoteFileChangedError, REMOTE_PREVIEW_CHUNK_BYTES } from './remote-file-range.ts';

const CHUNK = REMOTE_PREVIEW_CHUNK_BYTES;
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

/** A host whose range answers wait until the test lets them go, in any order. It counts the bytes of the ranges read ahead (a file's
 *  first range, at offset 0, goes alone and is not counted). `raw`: the answers carry their bytes as a binary-record session does. */
function heldHost(versions, raw = false) {
  const pending = [];
  const offsets = [];
  let inFlightBytes = 0;
  let mostBytes = 0;
  let mostCalls = 0;
  const call = (method, params) => {
    assert.equal(method, 'previewProjectFileRange');
    const [, , , offset, length] = params;
    offsets.push(offset);
    const ahead = offset > 0 ? length : 0;
    inFlightBytes += ahead;
    mostBytes = Math.max(mostBytes, inFlightBytes);
    mostCalls = Math.max(mostCalls, pending.length + 1);
    return new Promise((resolve) => {
      pending.push({
        offset,
        answer: () => {
          inFlightBytes -= ahead;
          const { bytes, mtimeMs } = versions.current();
          const range = bytes.subarray(offset, offset + length);
          resolve({
            data: raw ? new Uint8Array(range) : Buffer.from(range).toString('base64'),
            mime: 'video/mp4',
            offset,
            size: bytes.length,
            mtimeMs,
          });
        },
      });
    });
  };
  /** Answers every waiting range, the newest first, until `done` settles. */
  const drain = async (done) => {
    let settled = false;
    done.then(
      () => (settled = true),
      () => (settled = true)
    );
    while (!settled) {
      await tick();
      while (pending.length) pending.pop().answer();
    }
  };
  return { call, drain, offsets, stats: () => ({ mostBytes, mostCalls }) };
}

const patterned = (size, seed) => {
  const bytes = Buffer.alloc(size);
  for (let i = 0; i < size; i += 1) bytes[i] = (i * 7 + seed) & 0xff;
  return bytes;
};

test('a version change while ranges are out restarts the read once from a single version, never splicing', async () => {
  const v1 = patterned(CHUNK * 5, 3);
  const v2 = patterned(CHUNK * 5 + 9, 4);
  let answered = 0;
  const host = heldHost({
    current: () => {
      answered += 1;
      return answered <= 2 ? { bytes: v1, mtimeMs: 1 } : { bytes: v2, mtimeMs: 2 };
    },
  });
  const reading = readRemoteFile(host.call, ['p', 'a.mp4', null], 64 * 1024 * 1024);
  await host.drain(reading);
  const read = await reading;
  assert.ok(Buffer.from(read.parts[0]).equals(v2), 'the restarted read holds only the new version');
  assert.equal(host.offsets.filter((offset) => offset === 0).length, 2, 'restarted from the first range');
  assert.ok(host.stats().mostCalls >= 2, 'the change answered while other ranges were out');

  let mtime = 0;
  const flapping = heldHost({
    current: () => {
      mtime += 1;
      return { bytes: v1, mtimeMs: mtime };
    },
  });
  const failing = readRemoteFile(flapping.call, ['p', 'a.mp4', null], 64 * 1024 * 1024);
  await flapping.drain(failing);
  await assert.rejects(failing, RemoteFileChangedError);
});

test('raw range answers are placed as they came, and a version change restarts the read as with base64', async () => {
  const bytes = patterned(CHUNK * 4 + 17, 6);
  const host = heldHost({ current: () => ({ bytes, mtimeMs: 5 }) }, true);
  const reading = readRemoteFile(host.call, ['p', 'a.mp4', null], 64 * 1024 * 1024);
  await host.drain(reading);
  assert.ok(Buffer.from((await reading).parts[0]).equals(bytes));

  const v1 = patterned(CHUNK * 5, 7);
  const v2 = patterned(CHUNK * 5 + 9, 8);
  let answered = 0;
  const changing = heldHost(
    {
      current: () => {
        answered += 1;
        return answered <= 2 ? { bytes: v1, mtimeMs: 1 } : { bytes: v2, mtimeMs: 2 };
      },
    },
    true
  );
  const restarted = readRemoteFile(changing.call, ['p', 'a.mp4', null], 64 * 1024 * 1024);
  await changing.drain(restarted);
  assert.ok(Buffer.from((await restarted).parts[0]).equals(v2), 'only the new version, never spliced');
  assert.equal(changing.offsets.filter((offset) => offset === 0).length, 2, 'restarted from the first range');
});

/** A host of one file whose ranges from `cutFrom` on fail as a lost connection does, until `cut` is turned off. Its answers name
 *  the content `v<mtime>` unless the file says otherwise (`version: null`: a host before 1.5.6, which names none). */
function cuttingHost(file) {
  const host = { cut: true, cutFrom: CHUNK * 2, asked: [] };
  host.call = async (_method, params) => {
    const [, , , offset, length] = params;
    host.asked.push(offset);
    if (host.cut && offset >= host.cutFrom) throw Object.assign(new Error('connection lost'), { code: 'lost' });
    const { bytes, mtimeMs, version = `v${mtimeMs}` } = file.current();
    return {
      data: Buffer.from(bytes.subarray(offset, offset + length)).toString('base64'),
      mime: 'video/mp4',
      offset,
      size: bytes.length,
      mtimeMs,
      ...(version === null ? {} : { version }),
    };
  };
  return host;
}

test('a read cut short goes on from its first missing byte when given its token again, and its progress never goes back', async () => {
  const bytes = patterned(CHUNK * 5 + 11, 9);
  const host = cuttingHost({ current: () => ({ bytes, mtimeMs: 3 }) });
  const resume = {};
  const seen = [];
  const restarts = [];
  const options = {
    resume,
    onProgress: (received, total) => seen.push([received, total]),
    onRestart: () => restarts.push(true),
  };
  await assert.rejects(readRemoteFile(host.call, ['p', 'a.mp4', null], 64 * 1024 * 1024, options), /connection lost/);
  assert.deepEqual(seen.at(-1), [CHUNK * 2, bytes.length], 'two ranges were placed before the cut');
  host.cut = false;
  host.asked.length = 0;
  const read = await readRemoteFile(host.call, ['p', 'a.mp4', null], 64 * 1024 * 1024, options);
  assert.ok(Buffer.from(read.parts[0]).equals(bytes), 'the kept bytes and the rest make the file');
  assert.equal(host.asked[0], CHUNK * 2, 'the first range asked for is the first one missing, alone');
  assert.deepEqual(
    [...host.asked].sort((a, b) => a - b),
    [CHUNK * 2, CHUNK * 3, CHUNK * 4, CHUNK * 5],
    'nothing already held is asked for again'
  );
  assert.ok(
    seen.every(([received], index) => index === 0 || received > seen[index - 1][0]),
    'progress only grows'
  );
  assert.deepEqual(seen.at(-1), [bytes.length, bytes.length]);
  assert.deepEqual(restarts, []);

  host.asked.length = 0;
  await readRemoteFile(host.call, ['p', 'a.mp4', null], 64 * 1024 * 1024, options);
  assert.equal(host.asked[0], 0, 'a finished read keeps nothing: the next one starts at the first byte');
});

test('a read given a token whose bytes are of an older version of the file starts over and says so', async () => {
  const v1 = patterned(CHUNK * 4, 10);
  const v2 = patterned(CHUNK * 4 + 3, 11);
  let file = { bytes: v1, mtimeMs: 1 };
  const host = cuttingHost({ current: () => file });
  const resume = {};
  const restarts = [];
  const options = { resume, onRestart: () => restarts.push(true) };
  await assert.rejects(readRemoteFile(host.call, ['p', 'a.mp4', null], 64 * 1024 * 1024, options));
  file = { bytes: v2, mtimeMs: 2 };
  host.cut = false;
  host.asked.length = 0;
  const read = await readRemoteFile(host.call, ['p', 'a.mp4', null], 64 * 1024 * 1024, options);
  assert.ok(Buffer.from(read.parts[0]).equals(v2), 'only the new version, never spliced');
  assert.deepEqual(host.asked.slice(0, 2), [CHUNK * 2, 0], 'the version check, then the first byte');
  assert.deepEqual(restarts, [true], 'the restart is said once');

  const other = {};
  await assert.rejects(
    readRemoteFile(cuttingHost({ current: () => file }).call, ['p', 'a.mp4', null], 64 * 1024 * 1024, { resume: other })
  );
  host.asked.length = 0;
  await readRemoteFile(host.call, ['p', 'b.mp4', null], 64 * 1024 * 1024, { resume: other });
  assert.equal(host.asked[0], 0, 'bytes of another file are never gone on from');
});

test('kept bytes are gone on from only while the host names the same content, whatever its size and time say', async () => {
  const first = patterned(CHUNK * 4, 12);
  const second = patterned(CHUNK * 4, 13);
  // Another recording of the same size and format put in place with the first one's modification time.
  let file = { bytes: first, mtimeMs: 5, version: 'ino1:ctime1' };
  const host = cuttingHost({ current: () => file });
  const restarts = [];
  const options = { resume: {}, onRestart: () => restarts.push(true) };
  await assert.rejects(readRemoteFile(host.call, ['p', 'take.wav', null], 64 * 1024 * 1024, options));
  file = { bytes: second, mtimeMs: 5, version: 'ino2:ctime2' };
  host.cut = false;
  host.asked.length = 0;
  const read = await readRemoteFile(host.call, ['p', 'take.wav', null], 64 * 1024 * 1024, options);
  assert.ok(Buffer.from(read.parts[0]).equals(second), 'the replacement alone, never joined to the first one');
  assert.deepEqual(host.asked.slice(0, 2), [CHUNK * 2, 0], 'the content check, then the first byte');
  assert.deepEqual(restarts, [true]);

  // A host that names no content: nothing is kept, the next read starts at the first byte.
  const old = cuttingHost({ current: () => ({ bytes: first, mtimeMs: 5, version: null }) });
  const token = {};
  await assert.rejects(readRemoteFile(old.call, ['p', 'old.wav', null], 64 * 1024 * 1024, { resume: token }));
  old.cut = false;
  old.asked.length = 0;
  await readRemoteFile(old.call, ['p', 'old.wav', null], 64 * 1024 * 1024, { resume: token });
  assert.equal(old.asked[0], 0);
});
