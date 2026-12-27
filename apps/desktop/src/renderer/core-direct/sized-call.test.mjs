import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import { BLOB_REF_FIELDS } from '../../shared/core-lanes/blob-ref-fields.ts';
import { localizeCodedError } from '../localized-error.ts';
import { phoneTransferCall } from '../remote-transfer-call.ts';
import { sizedCall } from './sized-call.ts';

const FRAME = 256 * 1024;
const harness = () => {
  const sent = [];
  const blobs = [];
  const client = {
    server: {
      limits: { maxInboundFrameBytes: FRAME, maxBlobPutChunkBytes: 190000, maxUploadInFlightBytes: 3 * 1024 * 1024 },
    },
    call: async (method, params) => {
      sent.push({ method, params });
      return { ok: true };
    },
    putBlob: async (bytes, mediaType) => {
      blobs.push({ bytes, mediaType });
      return { blob: { digest: `sha256:${blobs.length}`, bytes: bytes.length, mediaType } };
    },
  };
  return { client, sent, blobs };
};
const frameBytes = (params) => Buffer.byteLength(JSON.stringify(params));

test('large_image_ref', async () => {
  const { client, sent, blobs } = harness();
  const raw = Buffer.alloc(300 * 1024, 7);
  const params = {
    input: {
      prompt: [
        { type: 'text', text: 'see' },
        { type: 'image', data: raw.toString('base64') },
        { type: 'image', data: `data:image/png;base64,${raw.toString('base64')}` },
      ],
    },
  };
  await sizedCall(client, 'turn/start', params);
  assert.equal(blobs.length, 2);
  const prompt = sent[0].params.input.prompt;
  const uploaded = new Map(blobs.map(({ bytes }, i) => [`sha256:${i + 1}`, bytes]));
  assert.equal(prompt[1].data.as, 'base64');
  assert.deepEqual(Buffer.from(uploaded.get(prompt[1].data.$blobRef)), raw);
  // A data URL travels as its text: a "base64" reference would expand without the `data:...;base64,` prefix.
  assert.equal(prompt[2].data.as, 'text');
  assert.equal(new TextDecoder().decode(uploaded.get(prompt[2].data.$blobRef)), params.input.prompt[2].data);
  assert.equal(prompt[0].text, 'see');
});

test('several supported attachment fields that together exceed a frame still submit', async () => {
  const { client, sent, blobs } = harness();
  const data = Buffer.alloc(42 * 1024, 23).toString('base64');
  const prompt = Array.from({ length: 5 }, () => ({ type: 'image', data, mimeType: 'image/png' }));
  await sizedCall(client, 'turn/start', { input: { prompt } });
  assert.equal(sent.length, 1);
  assert.ok(frameBytes(sent[0].params) < FRAME);
  for (const part of sent[0].params.input.prompt) {
    const restored =
      typeof part.data === 'string'
        ? part.data
        : Buffer.from(blobs[Number(part.data.$blobRef.slice(7)) - 1].bytes).toString('base64');
    assert.equal(restored, data);
  }
});

test('new, existing, and room submissions preserve large display and goal text', async () => {
  const displayText = '表'.repeat(100_000);
  const goalCommand = 'goal '.repeat(60_000);
  for (const [method, key] of [
    ['thread/start', 'initialInput'],
    ['turn/start', 'input'],
    ['room/send', 'input'],
  ]) {
    const { client, sent, blobs } = harness();
    await sizedCall(client, method, { [key]: { prompt: 'go', options: { displayText, goalCommand } } });
    assert.ok(frameBytes(sent[0].params) < FRAME);
    const restored = (ref) => {
      assert.equal(ref.as, 'text');
      return new TextDecoder().decode(blobs[Number(ref.$blobRef.slice(7)) - 1].bytes);
    };
    const options = sent[0].params[key].options;
    assert.equal(restored(options.displayText), displayText);
    assert.equal(restored(options.goalCommand), goalCommand);
  }
});

const AUTOMATION_SAVES = ['channel/saveSchedule', 'channel/saveWebhook'];
const automationEntry = (kind, mimeType, bytes) => ({
  threadId: 't1',
  entry: {
    name: 'morning',
    instructions: 'listen',
    attachments: [{ kind, name: 'file', mimeType, data: Buffer.alloc(bytes, 5).toString('base64') }],
  },
});

test('a schedule or webhook saves its files of up to 20 MB, from the desktop and from the phone', async () => {
  const limit = 20 * 1024 * 1024;
  for (const [kind, mimeType] of [
    ['audio', 'audio/mpeg'],
    ['pdf', 'application/pdf'],
  ]) {
    for (const method of AUTOMATION_SAVES) {
      for (const call of [sizedCall, phoneTransferCall]) {
        const { client, sent, blobs } = harness();
        await call(client, method, automationEntry(kind, mimeType, limit));
        assert.equal(blobs[0].bytes.length, limit);
        const [file] = sent[0].params.entry.attachments;
        assert.deepEqual(file, { kind, name: 'file', mimeType, data: { $blobRef: 'sha256:1', as: 'base64' } });
        assert.ok(frameBytes(sent[0].params) < FRAME);
      }
    }
  }
});

test('a core that takes no reference there gets the file inline, or the user is told to update it', async () => {
  // The refusal of a core whose table does not list the pointer (blob/param_refs.rs `scan`), before the method runs.
  const olderCore = () => {
    const made = harness();
    const take = made.client.call;
    made.client.call = async (method, params) => {
      await take(method, params);
      if (typeof params.entry.attachments[0].data === 'string') return { ok: true };
      const data = { reason: 'invalidParams', path: '/entry/attachments/0/data', expected: 'a string' };
      throw Object.assign(new Error('refused'), { detail: { kind: 'rpc', code: -32602, reason: data.reason, data } });
    };
    return made;
  };
  for (const method of AUTOMATION_SAVES) {
    const fits = olderCore();
    const params = automationEntry('audio', 'audio/mpeg', 150 * 1024);
    assert.deepEqual(await sizedCall(fits.client, method, params), { ok: true });
    assert.deepEqual(fits.sent.at(-1).params, params);

    const over = olderCore();
    await assert.rejects(
      sizedCall(over.client, method, automationEntry('audio', 'audio/mpeg', 300 * 1024)),
      (error) => /older version/.test(localizeCodedError(error)) && /older version/.test(error.message)
    );
    assert.equal(over.sent.length, 1);
  }
});

test('table_matches_rust_json', () => {
  const rust = JSON.parse(
    readFileSync(
      new URL('../../../../../native/core/crates/mixdog-app-protocol/src/boundary/blob_fields.json', import.meta.url),
      'utf8'
    )
  ).methods;
  assert.deepEqual(BLOB_REF_FIELDS, rust);
});
