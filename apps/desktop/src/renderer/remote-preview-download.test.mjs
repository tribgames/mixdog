// A preview a paired device reads whole over RPC (no media lane): its bytes as they come, and the user's stop.
import assert from 'node:assert/strict';
import test from 'node:test';

import { createRemotePreviewApi, readRemoteVisualizePane } from './remote-file-preview.ts';
import { isPreviewCancelled, readRemoteFile, REMOTE_PREVIEW_CHUNK_BYTES } from './remote-file-range.ts';
import { createRemoteCallQueue } from './remote-protocol-queue.ts';
import { isRemoteConnectionInterruptedError, remoteConnectionInterruptedError } from './remote-connection-state.ts';

const SIZE = 3 * REMOTE_PREVIEW_CHUNK_BYTES + 5;
const RANGE_METHODS = new Set(['previewProjectFileRange', 'visualizePaneRange']);

/** A PC holding one `SIZE`-byte video; `hold(offset, rel)` keeps that range's answer back until the test releases it. Its range
 *  reads wait in the connection's call queue as the router's do (remote-shim-protocol.ts): a stopped one leaves the queue. */
function host({ hold } = {}) {
  const ranges = [];
  const held = [];
  const queue = createRemoteCallQueue();
  const range = (offset, length, rel) => {
    ranges.push(offset);
    const bytes = Math.max(0, Math.min(length, SIZE - offset));
    const answer = {
      data: Buffer.alloc(bytes, 7).toString('base64'),
      mime: 'video/mp4',
      offset,
      size: SIZE,
      mtimeMs: 1,
    };
    if (!hold?.(offset, rel)) return Promise.resolve(answer);
    return new Promise((resolve) => held.push(() => resolve(answer)));
  };
  const answer = async (method, params) => {
    if (method === 'previewProjectFile' || method === 'visualizePaneFile') {
      return { kind: 'video', mime: 'video/mp4', mtimeMs: 1, size: SIZE, rel: 'v.mp4' };
    }
    if (method === 'previewProjectFileRange') return range(params[3], params[4], params[1]);
    if (method === 'visualizePaneRange') return range(params[3], params[4], params[2]);
    throw new Error(`unexpected ${method}`);
  };
  const call = (method, params = [], signal) => {
    if (!RANGE_METHODS.has(method)) return answer(method, params);
    return new Promise((resolve, reject) => {
      queue.run(method, async () => resolve(await answer(method, params)), undefined, signal).catch(reject);
    });
  };
  return { call, ranges, held, lane: () => queue.stats() };
}

const idleLane = { queued: 0, active: 0, waitingKeys: 0 };

test('a preview read whole reports its bytes up to the whole file', async () => {
  const pc = host();
  const seen = [];
  const api = createRemotePreviewApi(pc.call);
  const preview = await api.previewProjectFile('C:/p', 'v.mp4', undefined, {
    onProgress: (received, total) => seen.push([received, total]),
  });
  assert.match(preview.url, /^blob:/);
  URL.revokeObjectURL(preview.url);
  assert.equal(seen.length, 4, 'one report per range');
  assert.deepEqual(seen.at(-1), [SIZE, SIZE]);
  assert.ok(
    seen.every(([received], index) => index === 0 || received > seen[index - 1][0]),
    'it only grows'
  );
});

test('a cancelled preview stops at once, asks for no further range, and leaves the range lane', async () => {
  const pc = host({ hold: (offset) => offset > 0 });
  const stop = new AbortController();
  const api = createRemotePreviewApi(pc.call);
  const loading = api.previewProjectFile('C:/p', 'v.mp4', undefined, { signal: stop.signal });
  while (pc.held.length === 0) await new Promise((resolve) => setImmediate(resolve));
  const asked = pc.ranges.length;
  stop.abort();
  await assert.rejects(loading, (error) => isPreviewCancelled(error));
  assert.deepEqual(pc.lane(), idleLane, 'its ranges still out hold no slot');
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(pc.ranges.length, asked, 'nothing more is asked for');
});

test('previews cancelled with their ranges still out never hold back the next one', { timeout: 10_000 }, async () => {
  const pc = host({ hold: (offset, rel) => rel !== 'next.mp4' && offset > 0 });
  const api = createRemotePreviewApi(pc.call);
  for (const rel of ['a.mp4', 'b.mp4']) {
    const stop = new AbortController();
    const held = pc.held.length;
    const loading = api.previewProjectFile('C:/p', rel, undefined, { signal: stop.signal });
    while (pc.held.length === held) await new Promise((resolve) => setImmediate(resolve));
    stop.abort();
    await assert.rejects(loading, (error) => isPreviewCancelled(error));
  }
  assert.ok(pc.held.length >= 4, `${pc.held.length} ranges are still out`);
  const next = await api.previewProjectFile('C:/p', 'next.mp4');
  assert.match(next.url, /^blob:/);
  URL.revokeObjectURL(next.url);
});

test('two previews of one file share its read: each gets its own progress, and closing one never stops the other', async () => {
  const pc = host({ hold: (offset) => offset > 0 });
  const api = createRemotePreviewApi(pc.call);
  const first = { stop: new AbortController(), seen: [] };
  const second = { stop: new AbortController(), seen: [] };
  const open = (consumer) =>
    api.previewProjectFile('C:/p', 'v.mp4', undefined, {
      signal: consumer.stop.signal,
      onProgress: (received, total) => consumer.seen.push([received, total]),
    });
  const loadingFirst = open(first);
  while (pc.held.length === 0) await new Promise((resolve) => setImmediate(resolve));
  const loadingSecond = open(second);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(
    second.seen,
    [[REMOTE_PREVIEW_CHUNK_BYTES, SIZE]],
    'the second preview is told what was read so far'
  );
  first.stop.abort();
  await assert.rejects(loadingFirst, (error) => isPreviewCancelled(error));
  for (const release of pc.held.splice(0)) release();
  const preview = await loadingSecond;
  assert.match(preview.url, /^blob:/);
  URL.revokeObjectURL(preview.url);
  assert.deepEqual(second.seen.at(-1), [SIZE, SIZE]);
  assert.deepEqual(first.seen, [[REMOTE_PREVIEW_CHUNK_BYTES, SIZE]], 'the closed preview hears nothing more');
  assert.deepEqual(pc.ranges.filter((offset) => offset === 0).length, 1, 'one read of the file');
});

test('a shared read stops once every preview of it was closed, and the next preview reads the file again', async () => {
  let holding = true;
  const pc = host({ hold: (offset) => holding && offset > 0 });
  const api = createRemotePreviewApi(pc.call);
  const stops = [new AbortController(), new AbortController()];
  const first = api.previewProjectFile('C:/p', 'v.mp4', undefined, { signal: stops[0].signal });
  while (pc.held.length === 0) await new Promise((resolve) => setImmediate(resolve));
  const second = api.previewProjectFile('C:/p', 'v.mp4', undefined, { signal: stops[1].signal });
  await new Promise((resolve) => setImmediate(resolve));
  const asked = pc.ranges.length;
  stops[0].abort();
  await assert.rejects(first, (error) => isPreviewCancelled(error));
  stops[1].abort();
  await assert.rejects(second, (error) => isPreviewCancelled(error));
  assert.deepEqual(pc.lane(), idleLane, 'the stopped read holds no slot');
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(pc.ranges.length, asked, 'nothing more is asked for');
  holding = false;
  const again = await api.previewProjectFile('C:/p', 'v.mp4');
  assert.match(again.url, /^blob:/);
  URL.revokeObjectURL(again.url);
  assert.equal(pc.ranges.filter((offset) => offset === 0).length, 2, 'the next preview reads it anew');
});

test('a media pane read whole reports its bytes and stops when cancelled', async () => {
  const pc = host({ hold: (offset) => offset > 0 });
  const seen = [];
  const stop = new AbortController();
  const loading = readRemoteVisualizePane(pc.call, 's1', 't1', 0, undefined, undefined, {
    signal: stop.signal,
    onProgress: (received, total) => seen.push([received, total]),
  });
  while (pc.held.length === 0) await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen, [[REMOTE_PREVIEW_CHUNK_BYTES, SIZE]]);
  stop.abort();
  await assert.rejects(loading, (error) => isPreviewCancelled(error));
  assert.deepEqual(pc.lane(), idleLane, 'its ranges still out hold no slot');
});

test('progress counts the bytes each answer carries against the size of the version read, across a restart', async () => {
  const SMALL = 2 * REMOTE_PREVIEW_CHUNK_BYTES + 3;
  let answered = 0;
  const call = async (method, params = []) => {
    if (method === 'previewProjectFile') return { kind: 'video', mime: 'video/mp4', mtimeMs: 1, size: SIZE };
    // The first two answers are of the version the preview was opened on; the file then shrinks, and the read starts over.
    answered += 1;
    const [size, mtimeMs] = answered <= 2 ? [SIZE, 1] : [SMALL, 2];
    const [, , , offset, length] = params;
    const bytes = Math.max(0, Math.min(length, size - offset));
    return { data: Buffer.alloc(bytes, 7).toString('base64'), mime: 'video/mp4', offset, size, mtimeMs };
  };
  const seen = [];
  const preview = await createRemotePreviewApi(call).previewProjectFile('C:/p', 'v.mp4', undefined, {
    onProgress: (received, total) => seen.push([received, total]),
  });
  URL.revokeObjectURL(preview.url);
  assert.deepEqual(seen.at(-1), [SMALL, SMALL], 'it ends at the whole of the version read');
  assert.ok(
    seen.every(([received, total]) => received <= total),
    'never past the size'
  );
  assert.ok(
    seen.slice(0, -1).every(([received, total]) => received < total || total !== SMALL),
    'never whole before the last byte'
  );
});

/** A PC holding `SIZE`-byte videos whose ranges from 2 MiB on fail as a lost connection does while `cut` holds. */
function cuttingPc() {
  const pc = { asked: [], cut: true, mtimeMs: 1 };
  pc.call = async (method, params = []) => {
    if (method === 'previewProjectFile' || method === 'visualizePaneFile') {
      return {
        kind: 'video',
        mime: 'video/mp4',
        mtimeMs: pc.mtimeMs,
        size: SIZE,
        rel: 'v.mp4',
        mediaAssetId: 'asset-1',
      };
    }
    const [offset, length] = params.slice(3, 5);
    pc.asked.push(offset);
    if (pc.cut && offset >= 2 * REMOTE_PREVIEW_CHUNK_BYTES) throw remoteConnectionInterruptedError();
    const bytes = Math.max(0, Math.min(length, SIZE - offset));
    return {
      data: Buffer.alloc(bytes, 7).toString('base64'),
      mime: 'video/mp4',
      offset,
      size: SIZE,
      mtimeMs: pc.mtimeMs,
      version: `v${pc.mtimeMs}`,
    };
  };
  return pc;
}

const lost = (error) => isRemoteConnectionInterruptedError(error);

test('a file preview a lost connection cut short goes on from its bytes so far when loaded again with its token', async () => {
  const pc = cuttingPc();
  const api = createRemotePreviewApi(pc.call);
  const seen = [];
  const restarts = [];
  const download = {
    resume: {},
    signal: new AbortController().signal,
    onProgress: (received) => seen.push(received),
    onRestart: () => restarts.push(true),
  };
  await assert.rejects(api.previewProjectFile('C:/p', 'v.mp4', undefined, download), lost);
  pc.cut = false;
  pc.asked.length = 0;
  const preview = await api.previewProjectFile('C:/p', 'v.mp4', undefined, download);
  URL.revokeObjectURL(preview.url);
  assert.equal(pc.asked[0], 2 * REMOTE_PREVIEW_CHUNK_BYTES, 'it asks for the first missing range, not the first byte');
  assert.ok(!pc.asked.includes(0), 'nothing held is read again');
  assert.ok(
    seen.every((received, index) => index === 0 || received > seen[index - 1]),
    'progress never goes back'
  );
  assert.deepEqual(restarts, []);

  // Cut short again, then the file changes: the next load starts over and says why.
  const again = { ...download, resume: {} };
  pc.cut = true;
  await assert.rejects(api.previewProjectFile('C:/p', 'w.mp4', undefined, again), lost);
  pc.cut = false;
  pc.mtimeMs = 2;
  pc.asked.length = 0;
  const changed = await api.previewProjectFile('C:/p', 'w.mp4', undefined, again);
  URL.revokeObjectURL(changed.url);
  assert.deepEqual(pc.asked.slice(0, 2), [2 * REMOTE_PREVIEW_CHUNK_BYTES, 0], 'the version check, then the first byte');
  assert.deepEqual(restarts, [true]);
});

test('two previews of one read cut short keep its bytes once: the one that finishes it lets them go for both', async () => {
  const pc = cuttingPc();
  const api = createRemotePreviewApi(pc.call);
  const [first, second] = [{ resume: {} }, { resume: {} }];
  await Promise.all([
    assert.rejects(api.previewProjectFile('C:/p', 'v.mp4', undefined, first), lost),
    assert.rejects(api.previewProjectFile('C:/p', 'v.mp4', undefined, second), lost),
  ]);
  assert.equal(pc.asked.filter((offset) => offset === 0).length, 1, 'one read of the file');
  pc.cut = false;
  pc.asked.length = 0;
  const preview = await api.previewProjectFile('C:/p', 'v.mp4', undefined, second);
  URL.revokeObjectURL(preview.url);
  assert.equal(pc.asked[0], 2 * REMOTE_PREVIEW_CHUNK_BYTES, 'the second goes on from the shared bytes');
  pc.asked.length = 0;
  await readRemoteFile(pc.call, ['C:/p', 'v.mp4', null], SIZE, { resume: first.resume });
  assert.equal(pc.asked[0], 0, 'the first preview holds nothing more');
});

test('a media pane cut short that then streams lets its kept bytes go', async (t) => {
  const pc = cuttingPc();
  const fetch = globalThis.fetch;
  t.after(() => {
    globalThis.fetch = fetch;
  });
  const download = { resume: {} };
  await assert.rejects(readRemoteVisualizePane(pc.call, 's1', 't1', 0, undefined, undefined, download), lost);
  globalThis.fetch = async () => ({ ok: true, body: null });
  const streamed = await readRemoteVisualizePane(
    pc.call,
    's1',
    't1',
    0,
    (asset) => `https://relay.test/media/${asset}`,
    undefined,
    download
  );
  assert.equal(streamed.url, 'https://relay.test/media/asset-1');
  pc.cut = false;
  pc.asked.length = 0;
  const whole = await readRemoteVisualizePane(pc.call, 's1', 't1', 0, undefined, undefined, download);
  URL.revokeObjectURL(whole.url);
  assert.equal(pc.asked[0], 0, 'the streamed load let the kept bytes go');
});
