// "Save bytes on this device" and the paired-device behaviours built on it:
// the sink choice (phone app native save vs browser), the attachment bridge
// that used to open a blob tab, and generated media without a media lane.
import assert from 'node:assert/strict';
import test from 'node:test';

import { NATIVE_FILE_SAVE_MAX_CHUNK_BYTES } from '../shared/native-file-save.ts';
import { FileSaveError, saveBlobWithSink } from './file-download-transfer.ts';

function nativeSink(overrides = {}) {
  const calls = [];
  const call = async (method, args) => {
    calls.push([method, args]);
    if (overrides[method]) return overrides[method](args);
    switch (method) {
      case 'fileSaveBegin':
        return { ok: true, handle: 'h1' };
      case 'fileSaveWrite':
        return { ok: true, handle: 'h1', written: args.offset + Buffer.from(args.data, 'base64').length };
      case 'fileSaveFinish':
        return { ok: true, handle: 'h1', displayName: 'x', size: args.size, persisted: true };
      case 'fileSaveShare':
        return { ok: true, shared: true };
      default:
        return { ok: true, handle: 'h1' };
    }
  };
  return { sink: { kind: 'native', call }, calls };
}

test('a browser sink hands the blob to the browser delivery under the given name', async () => {
  const delivered = [];
  const blob = new Blob(['abc'], { type: 'text/plain' });
  const result = await saveBlobWithSink({ kind: 'browser' }, blob, 'a.txt', async (target, transfer) => {
    delivered.push([target.blob === blob, transfer]);
    return 'shared';
  });
  assert.equal(result, 'shared');
  assert.deepEqual(delivered, [[true, { name: 'a.txt', mime: 'text/plain' }]]);
});

test('the phone app saves natively: begin, acked chunks, finish, then its share sheet', async () => {
  const { sink, calls } = nativeSink();
  const size = NATIVE_FILE_SAVE_MAX_CHUNK_BYTES * 2 + 5;
  const result = await saveBlobWithSink(sink, new Blob([new Uint8Array(size)], { type: 'image/png' }), 'p.png', () => {
    throw new Error('the browser path must not run');
  });
  assert.equal(result, 'shared');
  assert.deepEqual(
    calls.map(([method]) => method),
    ['fileSaveBegin', 'fileSaveWrite', 'fileSaveWrite', 'fileSaveWrite', 'fileSaveFinish', 'fileSaveShare']
  );
  assert.deepEqual(calls[0][1], { name: 'p.png', mime: 'image/png', size, purpose: 'share' });
  assert.deepEqual(
    calls.filter(([method]) => method === 'fileSaveWrite').map(([, args]) => args.offset),
    [0, NATIVE_FILE_SAVE_MAX_CHUNK_BYTES, NATIVE_FILE_SAVE_MAX_CHUNK_BYTES * 2]
  );
});

test('a dismissed native share sheet is saved when the file persisted, dismissed when it did not', async () => {
  const dismissed = { fileSaveShare: () => ({ ok: true, shared: false }) };
  const kept = nativeSink(dismissed);
  assert.equal(await saveBlobWithSink(kept.sink, new Blob(['x']), 'a.txt'), 'saved');
  const staged = nativeSink({
    ...dismissed,
    fileSaveFinish: (args) => ({ ok: true, handle: 'h1', displayName: 'a', size: args.size, persisted: false }),
  });
  assert.equal(await saveBlobWithSink(staged.sink, new Blob(['x']), 'a.txt'), 'dismissed');
  const cancelled = nativeSink({ fileSaveBegin: () => ({ ok: false, error: 'cancelled' }) });
  assert.equal(await saveBlobWithSink(cancelled.sink, new Blob(['x']), 'a.txt'), 'dismissed');
});

test('a failed native write aborts the partial file and rejects; no sink rejects as no-sink', async () => {
  const failing = nativeSink({ fileSaveWrite: () => ({ ok: false, error: 'storage' }) });
  await assert.rejects(saveBlobWithSink(failing.sink, new Blob(['x']), 'a.txt'), FileSaveError);
  assert.ok(failing.calls.some(([method]) => method === 'fileSaveAbort'));
  await assert.rejects(saveBlobWithSink({ kind: 'none' }, new Blob(['x']), 'a.txt'), { reason: 'no-sink' });
});
