// A preview a paired device reads whole over RPC (no media lane): its bytes as they come, and the user's stop.
import assert from 'node:assert/strict';
import test from 'node:test';

import { createRemotePreviewApi } from './remote-file-preview.ts';
import { isPreviewCancelled, REMOTE_PREVIEW_CHUNK_BYTES } from './remote-file-range.ts';
import { createRemoteCallQueue } from './remote-protocol-queue.ts';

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
