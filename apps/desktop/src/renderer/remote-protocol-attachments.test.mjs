import assert from 'node:assert/strict';
import test from 'node:test';
import { LinkWindow } from '../../../../packages/protocol-client/src/index.ts';
import { adapter } from './remote-protocol-attachments.ts';
import { REMOTE_RANGES_IN_FLIGHT_BYTES } from './remote-file-range.ts';

const REF = 'ab'.repeat(32);
const PNG = Buffer.from('\x89PNG\r\n\x1a\n', 'binary');
const hostOf = (call) => {
  const sent = [];
  const client = {
    bulkReads: new LinkWindow(REMOTE_RANGES_IN_FLIGHT_BYTES),
    call: async (method, params) => {
      sent.push(method);
      return call(method, params);
    },
  };
  return { host: { ctx: {}, client: () => client, declareLane() {} }, sent };
};
/** The core's blob pages of `bytes` (`blob/read`). */
const blobPage = (bytes, params) => ({
  bytesB64: bytes.subarray(params.offset, params.offset + params.length).toString('base64'),
});

test("an attachment image over 2 MiB shows the PC's scaled thumbnail, in one call", async () => {
  const stored = Buffer.concat([PNG, Buffer.alloc(5 * 1024 * 1024)]);
  const { host, sent } = hostOf((method, params) => {
    if (method === 'desktop/attachment/thumbnail') {
      assert.deepEqual(params, { attachmentRef: REF });
      return { dataUrl: 'data:image/jpeg;base64,SCALED' };
    }
    return blobPage(stored, params);
  });
  assert.equal(await adapter.calls.readAttachmentThumbnail([REF], host), 'data:image/jpeg;base64,SCALED');
  assert.deepEqual(sent, ['desktop/attachment/thumbnail']);
});

test('a PC without the scaled thumbnail, or with none for the image, falls back to the stored image', async () => {
  const stored = Buffer.concat([PNG, Buffer.alloc(300 * 1024, 1)]);
  for (const thumbnail of [
    () => {
      throw Object.assign(new Error('unknown method'), { detail: { kind: 'rpc', code: -32601 } });
    },
    () => ({ dataUrl: null }),
  ]) {
    const { host, sent } = hostOf((method, params) =>
      method === 'desktop/attachment/thumbnail' ? thumbnail() : blobPage(stored, params)
    );
    assert.equal(
      await adapter.calls.readAttachmentThumbnail([REF], host),
      `data:image/png;base64,${stored.toString('base64')}`
    );
    assert.equal(sent[0], 'desktop/attachment/thumbnail');
    assert.ok(sent.slice(1).every((method) => method === 'blob/read'));
  }
  const missing = hostOf((method) => {
    if (method === 'desktop/attachment/thumbnail') return { dataUrl: null };
    throw { detail: { data: { reason: 'blobNotFound' } } };
  });
  assert.equal(await adapter.calls.readAttachmentThumbnail([REF], missing.host), null);
});

test('a thumbnail whose call the link lost fails, and the original is not sent in its place', async () => {
  for (const kind of ['connectionLost', 'requestTimeout']) {
    const { host, sent } = hostOf((method, params) => {
      if (method === 'desktop/attachment/thumbnail') throw Object.assign(new Error(kind), { detail: { kind } });
      return blobPage(Buffer.concat([PNG, Buffer.alloc(300 * 1024)]), params);
    });
    await assert.rejects(adapter.calls.readAttachmentThumbnail([REF], host), new RegExp(kind));
    assert.deepEqual(sent, ['desktop/attachment/thumbnail']);
  }
});

test('an attachment opened from a local path is read several ranges at a time and joined in order', async () => {
  const size = 7 * 1024 * 1024 + 11;
  const bytes = Buffer.alloc(size);
  for (let i = 0; i < size; i += 1) bytes[i] = (i * 13) & 0xff;
  let inFlight = 0;
  let most = 0;
  let mostBytes = 0;
  let inFlightBytes = 0;
  const ended = [];
  const { host } = hostOf(async (method, params) => {
    if (method === 'projectFs/readLocal') {
      return { name: 'a.bin', size, mimeType: 'application/octet-stream', transferId: 't1', version: 'v1' };
    }
    if (method === 'transfer/endRead') return ended.push(params.transferId);
    assert.equal(method, 'transfer/readRange');
    assert.equal(params.version, 'v1');
    inFlight += 1;
    inFlightBytes += params.length;
    most = Math.max(most, inFlight);
    mostBytes = Math.max(mostBytes, inFlightBytes);
    // Later ranges answer first.
    await new Promise((resolve) => setTimeout(resolve, 30 - Math.min(29, params.offset / (256 * 1024))));
    inFlight -= 1;
    inFlightBytes -= params.length;
    const end = Math.min(size, params.offset + params.length);
    return { data: bytes.subarray(params.offset, end).toString('base64'), eof: end >= size };
  });
  const file = await adapter.calls.readLocalFile(['C:/x/a.bin'], host);
  assert.equal(file.data, bytes.toString('base64'));
  assert.equal(file.name, 'a.bin');
  assert.deepEqual(ended, ['t1']);
  assert.ok(most >= 3, `ranges overlap (${most} at most)`);
  assert.ok(mostBytes <= REMOTE_RANGES_IN_FLIGHT_BYTES, `in flight ${mostBytes} B`);
});

test('a stored file is read several pages at a time and joined in order; one the PC lost is null', async () => {
  const bytes = Buffer.from(Array.from({ length: 4 * 1024 * 1024 + 5 }, (_, index) => (index * 13) & 0xff));
  let inFlight = 0;
  let most = 0;
  const pagesOf =
    (raw) =>
    async (method, { digest, offset, length }) => {
      assert.deepEqual([method, digest], ['blob/read', `sha256:${REF}`]);
      inFlight += 1;
      most = Math.max(most, inFlight);
      await new Promise((resolve) => setTimeout(resolve, offset ? 1 : 20));
      inFlight -= 1;
      const page = bytes.subarray(offset, offset + length);
      return { bytesB64: raw ? new Uint8Array(page) : page.toString('base64') };
    };
  for (const raw of [false, true]) {
    const { host } = hostOf(pagesOf(raw));
    let progress = 0;
    host.transferProgress = () => {
      progress += 1;
    };
    assert.equal(await adapter.calls.readStoredFile([REF, bytes.length], host), bytes.toString('base64'));
    assert.ok(progress > 1, 'each page keeps the call alive');
  }
  assert.ok(most > 1, `pages overlap (${most} at most)`);

  const answering = (error) => hostOf(() => Promise.reject(error)).host;
  const gone = { detail: { kind: 'rpc', data: { reason: 'blobNotFound' } } };
  assert.equal(await adapter.calls.readStoredFile([REF, 9], answering(gone)), null);
  assert.equal(await adapter.calls.readStoredFile(['../x', 9], answering(gone)), null);
  const lost = answering(new Error('connectionLost'));
  await assert.rejects(adapter.calls.readStoredFile([REF, 9], lost), /connectionLost/);
});

test('raw pages from a binary-record session make the same thumbnail and the same local file', async () => {
  const stored = Buffer.concat([PNG, Buffer.alloc(300 * 1024, 2)]);
  const { host } = hostOf((method, params) =>
    method === 'desktop/attachment/thumbnail'
      ? { dataUrl: null }
      : { bytesB64: new Uint8Array(stored.subarray(params.offset, params.offset + params.length)) }
  );
  assert.equal(
    await adapter.calls.readAttachmentThumbnail([REF], host),
    `data:image/png;base64,${stored.toString('base64')}`
  );

  const size = 3 * 1024 * 1024 + 5;
  const bytes = Buffer.alloc(size);
  for (let i = 0; i < size; i += 1) bytes[i] = (i * 17) & 0xff;
  const local = hostOf(async (method, params) => {
    if (method === 'projectFs/readLocal') {
      return { name: 'b.bin', size, mimeType: 'application/octet-stream', transferId: 't2', version: 'v1' };
    }
    if (method === 'transfer/endRead') return true;
    const end = Math.min(size, params.offset + params.length);
    return { data: new Uint8Array(bytes.subarray(params.offset, end)), eof: end >= size };
  });
  const file = await adapter.calls.readLocalFile(['C:/x/b.bin'], local.host);
  assert.ok(file.data instanceof Uint8Array && Buffer.from(file.data).equals(bytes), 'the file comes as its bytes');
});
