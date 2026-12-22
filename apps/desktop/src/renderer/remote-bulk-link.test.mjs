// Large reads and uploads over a modelled link, through the phone's own client and adapters: the link stays full, and an event of the PC
// or a small answer sent meanwhile waits behind about a quarter second of bytes.
import assert from 'node:assert/strict';
import test from 'node:test';
import { randomBytes } from 'node:crypto';
import { adapter as attachments } from './remote-protocol-attachments.ts';
import { adapter as files } from './remote-protocol-files.ts';
import { linkModel } from './test-support/link-model.mjs';

const MiB = 1024 * 1024;
const LINKS = [
  { mbps: 4, rttMs: 150 },
  { mbps: 20, rttMs: 60 },
];
const CONTENT = randomBytes(5 * MiB);
const DIGEST = `sha256:${'a'.repeat(64)}`;
const TRANSFER = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const VERSION = 'v'.repeat(43);

const range = ({ offset, length }) => new Uint8Array(CONTENT.subarray(offset, offset + length));
const handlers = {
  'blob/read': async (params) => ({ result: { bytesB64: range(params) } }),
  'blob/put': async () => ({ result: {} }),
  'projectFs/previewRange': async (params) => ({
    result: { data: range(params), mime: 'video/mp4', offset: params.offset, size: CONTENT.length, mtimeMs: 1 },
  }),
  'projectFs/readLocal': async () => ({
    result: { name: 'a.bin', size: CONTENT.length, mimeType: 'image/png', transferId: TRANSFER, version: VERSION },
  }),
  'transfer/readRange': async (params) => {
    const data = range(params);
    const eof = params.offset + data.length === CONTENT.length;
    return {
      result: { transferId: TRANSFER, version: VERSION, offset: params.offset, length: data.length, data, eof },
    };
  },
  'transfer/endRead': async () => ({ result: { ended: true } }),
  'thread/approval/answer': async () => ({ result: { accepted: true } }),
};

const ranges = (count, read) => Promise.all(Array.from({ length: count }, (_, index) => read(index)));
/** Each answers the content as one buffer. */
const READS = {
  'a stored blob': async ({ client }) =>
    Buffer.from(await client.readBlob({ blob: { digest: DIGEST, bytes: CONTENT.length, mediaType: 'image/png' } })),
  'a preview read three ranges ahead': async ({ host }) => {
    const parts = await ranges(5, (index) =>
      files.calls.previewProjectFileRange(['C:/p', 'a.mp4', null, index * MiB, MiB], host)
    );
    return Buffer.concat(parts.map((part) => part.data));
  },
  'a download of four ranges at once': async ({ host }) => {
    const parts = await ranges(5, (index) =>
      files.calls.fileDownloadRange([TRANSFER, index * MiB, MiB, VERSION], host)
    );
    return Buffer.concat(parts.map((part) => part.data));
  },
  'an attachment opened from a path': async ({ host }) =>
    Buffer.from((await attachments.calls.readLocalFile(['C:/x/a.bin'], host)).data),
};

/** What an open text file answers a window at a time (readwindow.rs), of text deflate shrinks by a quarter only. */
const TEXT = randomBytes(3 * MiB).toString('base64');
handlers['projectFs/readText'] = async ({ fromChar = 0, maxChars }) => {
  const nextChar = fromChar + maxChars;
  const more = nextChar < TEXT.length ? { readId: 'r', nextChar, totalChars: TEXT.length } : {};
  return { result: { content: TEXT.slice(fromChar, nextChar), encoding: 'utf8', ...more } };
};

/** Off-thread digests of the client, which take none of the link's time. */
let hashing = 0;
const digest = crypto.subtle.digest.bind(crypto.subtle);
crypto.subtle.digest = async (...args) => {
  hashing += 1;
  try {
    return await digest(...args);
  } finally {
    hashing -= 1;
  }
};
const busy = () => hashing > 0;

/** Runs `work` with an event of the PC and an approval every 100 ms, and answers how long each took at worst. */
async function beside(model, work) {
  const waits = { event: 0, approval: 0 };
  let over = false;
  const tick = () => {
    if (over) return;
    void model.event().then((ms) => {
      waits.event = Math.max(waits.event, ms);
    });
    const from = model.now();
    void model.client.call('thread/approval/answer', { threadId: 't', approvalId: 'a', result: {} }).then(
      () => {
        waits.approval = Math.max(waits.approval, model.now() - from);
      },
      // The one still out when the work is done ends with the client.
      () => undefined
    );
    model.at(model.now() + 100, tick);
  };
  tick();
  const { value, ms } = await model.run(work());
  over = true;
  model.client.close();
  return { value, ms, waits };
}

for (const { mbps, rttMs } of LINKS) {
  const bare = CONTENT.length / ((mbps * 1e6) / 8 / 1000);

  for (const [name, read] of Object.entries(READS)) {
    test(`${mbps} Mbit/s, ${rttMs} ms: ${name} fills the link and holds nothing live`, async () => {
      const model = await linkModel({ mbps, rttMs, handlers });
      const host = { ctx: {}, client: () => model.client, declareLane() {} };
      const { value, ms, waits } = await beside(model, () => read({ client: model.client, host }));
      assert.ok(value.equals(CONTENT), 'the bytes, in order');
      assert.ok(ms <= bare * 1.1 + 5 * rttMs, `${Math.round(ms)} ms for ${Math.round(bare)} ms of bytes`);
      assert.ok(waits.event <= 600, `an event waited ${Math.round(waits.event)} ms`);
      assert.ok(waits.approval <= 600 + rttMs, `an approval took ${Math.round(waits.approval)} ms`);
    });
  }

  test(`${mbps} Mbit/s, ${rttMs} ms: an open text file comes whole and holds nothing live`, async () => {
    const model = await linkModel({ mbps, rttMs, handlers });
    const host = { ctx: {}, client: () => model.client, declareLane() {} };
    const { value, waits } = await beside(model, () => files.calls.readProjectFile(['C:/p', 'a.txt', null], host));
    assert.equal(value.content, TEXT);
    // The first window is 400 000 characters whatever the link, a round trip for most files: 300 KB of this text.
    const first = 300_000 / ((mbps * 1e6) / 8 / 1000);
    assert.ok(waits.event <= 100 + first + rttMs, `an event waited ${Math.round(waits.event)} ms`);
  });

  test(`${mbps} Mbit/s, ${rttMs} ms: an upload fills the link and holds no approval`, async () => {
    const model = await linkModel({ mbps, rttMs, handlers, busy });
    const { ms, waits } = await beside(model, () => model.client.putBlob(CONTENT, 'image/jpeg'));
    assert.ok(ms <= bare * 1.1 + 5 * rttMs, `${Math.round(ms)} ms for ${Math.round(bare)} ms of bytes`);
    assert.ok(waits.approval <= 600 + rttMs, `an approval took ${Math.round(waits.approval)} ms`);
  });

  test(`${mbps} Mbit/s, ${rttMs} ms: a photo sent after a large text that deflated holds no approval`, async () => {
    const model = await linkModel({ mbps, rttMs, handlers, busy, compressText: true });
    const log = Buffer.from('2026-01-01 12:00:00 INFO request served in 12 ms\n'.repeat(120_000));
    await model.run(model.client.putBlob(new Uint8Array(log), 'text/plain'));
    const { waits } = await beside(model, () => model.client.putBlob(CONTENT, 'image/jpeg'));
    assert.ok(waits.approval <= 600 + rttMs, `an approval took ${Math.round(waits.approval)} ms`);
  });
}

test('a photo on its way when the phone goes from 20 Mbit/s to 2 over another leg: only what had left is ahead of an approval', async () => {
  const model = await linkModel({ mbps: 20, rttMs: 60, handlers, busy });
  const took = [];
  let over = false;
  const press = async () => {
    while (!over) {
      const from = model.now();
      await model.client.call('thread/approval/answer', { threadId: 't', approvalId: 'a', result: {} });
      took.push(Math.round(model.now() - from));
    }
  };
  model.at(1_000, () => {
    model.change(2, { newLeg: true });
    void press().catch(() => undefined);
  });
  await model.run(model.client.putBlob(CONTENT, 'image/jpeg'));
  over = true;
  model.client.close();
  const [first, ...later] = took;
  assert.ok(first <= 2_800, `the first approval took ${first} ms`);
  assert.ok(Math.max(...later) <= 1_200, `a later one took ${Math.max(...later)} ms`);
});

test('a preview that replaces a cancelled one does not wait for what the other had not sent', async () => {
  const model = await linkModel({ mbps: 4, rttMs: 150, handlers });
  const cancel = new AbortController();
  const host = { ctx: {}, client: () => model.client, declareLane() {} };
  const read = (rel, index, signal) =>
    files.calls.previewProjectFileRange(['C:/p', rel, null, index * MiB, MiB], { ...host, signal });
  const old = ranges(3, (index) => read('a.mp4', index, cancel.signal)).catch((error) => error.name);
  await model.run(new Promise((resolve) => model.at(1_000, resolve)));
  cancel.abort();
  const { ms } = await model.run(read('b.mp4', 0));
  assert.equal(await old, 'AbortError');
  model.client.close();
  // Its own 2.1 s of bytes, and at most what the first had on its way.
  assert.ok(ms <= 3_000, `${Math.round(ms)} ms`);
});
