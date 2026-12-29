// The media half of the service worker (public/sw-media.js) against a PC that seals its answers as the real one does.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
import { encryptMediaMeta, encryptMediaSegment, MEDIA_SEGMENT_BYTES } from '../shared/remote-media-crypto.ts';
import { clearHeldMedia, heldMediaScope } from './remote-held-media.ts';
import { fakeIndexedDB, fakeKeyRange } from './test-support/fake-indexeddb.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const source = readFileSync(new URL('./public/sw-media.js', import.meta.url), 'utf8');
const ORIGIN = 'https://relay.test';
const ASSET = 'aaaaaaaa-1111-4111-8111-aaaaaaaaaaaa';
const VERSION = 'v'.repeat(43);
const sid = (letter) => letter.repeat(43);
const newKey = () => crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt', 'decrypt']);

/** A PC with one file. `sent`: the segments that crossed; `cutAfter`: the first window breaks off after so many. `room`: what the
 *  phone keeps at most; `storage`: what each block waits for before it is stored. The worker's long waits pass fifty times as fast. */
async function openLane({ size, cutAfter = Number.POSITIVE_INFINITY, room, storage }) {
  const bytes = new Uint8Array(randomBytes(size));
  const key = await newKey();
  const asset = { assetId: ASSET, variant: 'original' };
  const pc = { bytes, key, asset, asked: [], sent: 0, version: VERSION };
  let cut = cutAfter;
  const fetch = async (url, { headers }) => {
    const [, from, to] = /^bytes=(\d+)-(\d+)$/.exec(headers.Range);
    const start = Number(from);
    const end = Math.min(Number(to), size - 1);
    const window = {
      start,
      query: new URL(url).searchParams,
      left: Math.ceil((end - start + 1) / MEDIA_SEGMENT_BYTES),
    };
    window.others = pc.asked.map(({ left }) => left);
    pc.asked.push(window);
    let at = -1;
    const body = new ReadableStream({
      async pull(stream) {
        if (at < 0) {
          at = start;
          stream.enqueue(
            await encryptMediaMeta(key, asset, { size, mime: 'video/mp4', start, end, version: pc.version })
          );
          return;
        }
        if (at > end) {
          stream.close();
          return;
        }
        if (cut === 0) {
          cut = Number.POSITIVE_INFINITY;
          stream.error(new Error('The path changed.'));
          return;
        }
        cut -= 1;
        const next = Math.min(end + 1, at + MEDIA_SEGMENT_BYTES);
        stream.enqueue(await encryptMediaSegment(key, asset, at, size, bytes.subarray(at, next)));
        pc.sent += 1;
        window.left -= 1;
        at = next;
      },
    });
    return new Response(body, { status: 200 });
  };
  const indexedDB = fakeIndexedDB();
  const sealing = {
    getRandomValues: (array) => crypto.getRandomValues(array),
    subtle: {
      decrypt: (...asked) => crypto.subtle.decrypt(...asked),
      encrypt: async (...asked) => {
        await storage;
        return crypto.subtle.encrypt(...asked);
      },
    },
  };
  const self = { crypto: sealing, indexedDB, IDBKeyRange: fakeKeyRange, clients: { matchAll: async () => [] } };
  const context = vm.createContext({
    self,
    fetch,
    setTimeout: (run, ms) => setTimeout(run, ms >= 5000 ? ms / 50 : ms),
    clearTimeout,
    MessageChannel,
    AbortController,
    Headers,
    Response,
    ReadableStream,
    TextEncoder,
    TextDecoder,
    URL,
    URLSearchParams,
    Uint8Array,
    ArrayBuffer,
    DataView,
  });
  const bounded = room ? source.replace('HELD_MAX_BYTES = 512 * 1024 * 1024', `HELD_MAX_BYTES = ${room}`) : source;
  const lane = vm.runInContext(`${bounded};mixdogMediaLane`, context);
  const read = async (session, range, version = VERSION) => {
    const url = `${ORIGIN}/media/${ASSET}?variant=original&sid=${session}&enc=e2ee1&fv=${version}`;
    const request = {
      method: 'GET',
      mode: 'cors',
      destination: 'video',
      url,
      headers: new Headers(range ? { range } : {}),
    };
    const before = pc.sent;
    const response = await lane.answer(request, lane.match(request, new URL(url)));
    const got = Buffer.from(await response.arrayBuffer());
    return { got, status: response.status, crossed: pc.sent - before };
  };
  const open = (session, held) =>
    lane.acceptKey({ type: lane.KEY_MESSAGE, sid: session, key, ...(held ? { held } : {}) });
  const stored = () => indexedDB.databases.get('mixdog-held-media')?.get('blocks') ?? new Map();
  const direct = (session, port) => lane.acceptKey({ type: lane.TRANSPORT_MESSAGE, sid: session, port });
  return { pc, read, open, stored, indexedDB, direct };
}

/** The page that carries the lane: answers a window's first segment, then nothing until it was asked twice whether it is there,
 *  which it answers when it is `alive`. */
function carrier(pc, { alive }) {
  const { port1, port2 } = new MessageChannel();
  let probes = 0;
  port1.onmessage = async ({ data: { range, port } }) => {
    const [, from, to] = /^bytes=(\d+)-(\d+)$/.exec(range);
    const size = pc.bytes.length;
    const start = Number(from);
    const end = Math.min(Number(to), size - 1);
    const send = (frame) => port.postMessage({ op: 'chunk', frame });
    const segment = async (at) => {
      const bytes = pc.bytes.subarray(at, Math.min(end + 1, at + MEDIA_SEGMENT_BYTES));
      send(await encryptMediaSegment(pc.key, pc.asset, at, size, bytes));
    };
    port.onmessage = async ({ data }) => {
      if (data.op === 'cancel') port.close();
      if (data.op !== 'probe' || !alive) return;
      probes += 1;
      port.postMessage({ op: 'alive' });
      if (probes < 2) return;
      for (let at = start + MEDIA_SEGMENT_BYTES; at <= end; at += MEDIA_SEGMENT_BYTES) await segment(at);
      port.postMessage({ op: 'end' });
      port.close();
    };
    port.postMessage({ op: 'head', status: 200 });
    send(await encryptMediaMeta(pc.key, pc.asset, { size, mime: 'video/mp4', start, end, version: pc.version }));
    await segment(start);
  };
  return { port: port2, close: () => port1.close() };
}

test('a stream asks for its next window before the open one ends, and one cut off goes on from its last byte', async () => {
  const size = 40 * MEDIA_SEGMENT_BYTES + 5;
  const { pc, read, open } = await openLane({ size, cutAfter: 3 });
  open(sid('A'));
  const { got, status, crossed } = await read(sid('A'));
  assert.deepEqual([status, Buffer.compare(got, pc.bytes)], [200, 0]);
  assert.equal(crossed, 41, 'no segment twice');
  assert.equal(pc.asked[1].start, 3 * MEDIA_SEGMENT_BYTES);
  assert.ok(pc.asked[2].others[1] > 0, 'the window before it was still coming');
});

test('a file streamed once does not cross again for its pairing, sealed on the phone and gone with its PC', async (t) => {
  const size = 9 * MEDIA_SEGMENT_BYTES;
  const { pc, read, open, stored, indexedDB } = await openLane({ size });
  const held = { key: await newKey(), scope: heldMediaScope('pc1', 'pairing') };
  open(sid('A'), held);
  assert.equal((await read(sid('A'))).crossed, 9);
  await waitFor(() => stored().size === 4);
  assert.equal(pc.asked[0].query.has('fv'), false, 'the relay is not told the version');
  const blocks = [...stored().values()].filter(({ sealed }) => sealed);
  assert.ok(blocks.every(({ sealed }) => Buffer.from(sealed).indexOf(pc.bytes.subarray(0, 32)) < 0));

  open(sid('B'), held);
  const again = await read(sid('B'));
  assert.deepEqual([again.crossed, Buffer.compare(again.got, pc.bytes)], [0, 0]);
  const part = await read(sid('B'), `bytes=${size - 100}-${size - 1}`);
  assert.deepEqual([part.status, part.crossed], [206, 0]);
  assert.equal(Buffer.compare(part.got, pc.bytes.subarray(size - 100)), 0);

  open(sid('C'), { key: await newKey(), scope: heldMediaScope('pc1', 'another pairing') });
  assert.equal((await read(sid('C'))).crossed, 9);
  globalThis.IDBKeyRange = fakeKeyRange;
  t.after(() => delete globalThis.IDBKeyRange);
  await clearHeldMedia('pc2', indexedDB);
  assert.ok(stored().size > 0);
  await clearHeldMedia('pc1', indexedDB);
  assert.equal(stored().size, 0);
});

test('a request that names a version is never answered by another one', async () => {
  const { pc, read, open } = await openLane({ size: 5 * MEDIA_SEGMENT_BYTES });
  open(sid('A'));
  assert.equal((await read(sid('A'), 'bytes=0-65535')).status, 206);
  pc.version = sid('w');
  assert.equal((await read(sid('A'), 'bytes=65536-131071')).status, 412);
  assert.equal((await read(sid('A'), 'bytes=65536-131071', pc.version)).status, 206);
});

test('what the phone keeps stays within its bound while files come, the one used longest ago going first', async () => {
  const block = 4 * MEDIA_SEGMENT_BYTES;
  const { pc, read, open, stored } = await openLane({ size: 4 * block, room: 6 * block });
  open(sid('A'), { key: await newKey(), scope: heldMediaScope('pc1', 'pairing') });
  const kept = () => [...stored().values()].filter(({ sealed }) => sealed).length;
  let most = 0;
  pc.version = sid('a');
  await read(sid('A'), undefined, pc.version);
  await waitFor(() => kept() === 4);
  pc.version = sid('b');
  const second = read(sid('A'), undefined, pc.version);
  await waitFor(() => {
    most = Math.max(most, kept());
    return [...stored().keys()].filter((key) => key.includes(pc.version)).length === 5;
  });
  await second;
  assert.deepEqual([most <= 6, kept()], [true, 4]);
  assert.equal((await read(sid('A'), undefined, pc.version)).crossed, 0, 'the newer one stayed');

  const small = await openLane({ size: 4 * block, room: 3 * block });
  small.open(sid('A'), { key: await newKey(), scope: heldMediaScope('pc1', 'pairing') });
  await small.read(sid('A'));
  await small.read(sid('A'));
  assert.equal(small.stored().size, 0, 'one larger than all of it is not kept');
});

test('a file that comes faster than the phone stores it is not held up, and what waits to be stored stays bounded', async () => {
  const block = 4 * MEDIA_SEGMENT_BYTES;
  let store;
  const storage = new Promise((resolve) => {
    store = resolve;
  });
  const { pc, read, open, stored } = await openLane({ size: 24 * block, storage });
  open(sid('A'), { key: await newKey(), scope: heldMediaScope('pc1', 'pairing') });
  assert.equal(Buffer.compare((await read(sid('A'))).got, pc.bytes), 0);
  store();
  const kept = () => [...stored().values()].filter(({ sealed }) => sealed).length;
  await waitFor(() => kept() === 16);
  assert.equal((await read(sid('A'))).crossed, 8 * 4, 'the blocks left out come again');
  await waitFor(() => kept() === 24);
});

test('a direct window whose page is gone goes on over the relay, and one that is only slow is waited for', async (t) => {
  for (const alive of [false, true]) {
    const { pc, read, open, direct } = await openLane({ size: 6 * MEDIA_SEGMENT_BYTES });
    const page = carrier(pc, { alive });
    t.after(page.close);
    open(sid('A'));
    direct(sid('A'), page.port);
    const { got, status, crossed } = await read(sid('A'));
    assert.deepEqual([status, Buffer.compare(got, pc.bytes)], [200, 0]);
    assert.equal(crossed, alive ? 0 : 5);
  }
});
