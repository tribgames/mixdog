// A phone's download read ahead and resumed: round trips of a 100 MB file, in-order writes of out-of-order answers,
// cancel mid-flight, and a failure that keeps the partial file to resume from instead of finishing it.
import assert from 'node:assert/strict';
import test from 'node:test';

import { LinkWindow } from '../../../../packages/protocol-client/src/index.ts';
import { FileDownloadError, FILE_DOWNLOAD_RANGES_IN_FLIGHT } from '../shared/file-downloads.ts';
import {
  defaultFileDownloadEnvironment,
  FileDownloadCancelledError,
  runFileDownload,
} from './file-download-transfer.ts';
import { remoteCallTimeoutError } from './remote-call-deadline.ts';
import {
  REMOTE_CONNECTION_READY_EVENT,
  remoteConnectionInterruptedError,
  setRemoteConnectionState,
} from './remote-connection-state.ts';
import { adapter } from './remote-protocol-files.ts';
import { createRemoteCallQueue } from './remote-protocol-queue.ts';
import { installTestDom } from './test-support/test-dom.mjs';

const SOURCE = { kind: 'link', sessionId: 's1', itemId: 'row-7', href: 'C:/out/build.bin' };
const MiB = 1024 * 1024;
const V1 = 'a'.repeat(43);
const V2 = 'b'.repeat(43);
const transferId = (n) => `aaaaaaaa-aaaa-aaaa-aaaa-${String(n).padStart(12, '0')}`;
const byteAt = (index) => (index * 7 + 3) % 251;
const tick = () => new Promise((resolve) => setImmediate(resolve));

function bytes(offset, length) {
  const out = Buffer.alloc(length);
  for (let i = 0; i < length; i += 1) out[i] = byteAt(offset + i);
  return out;
}

const base64Length = (data) => (data.length / 4) * 3 - (data.endsWith('==') ? 2 : data.endsWith('=') ? 1 : 0);

/** A native shell: in-order acked writes; `keep` holds the bytes for checking. */
function fakeNative({ keep = true } = {}) {
  const calls = [];
  const files = new Map();
  let handles = 0;
  const call = async (method, args) => {
    calls.push([method, method === 'fileSaveWrite' ? { handle: args.handle, offset: args.offset } : args]);
    if (method === 'fileSaveBegin') {
      handles += 1;
      files.set(`h${handles}`, { length: 0, chunks: [], size: args.size });
      return { ok: true, handle: `h${handles}` };
    }
    const file = files.get(args.handle);
    if (method === 'fileSaveWrite') {
      assert.equal(args.offset, file.length, 'each write starts where the last ack ended');
      const length = base64Length(args.data);
      if (keep) file.chunks.push(Buffer.from(args.data, 'base64'));
      file.length += length;
      return { ok: true, handle: args.handle, written: file.length };
    }
    if (method === 'fileSaveFinish') {
      // The shell refuses a file of another length than it was begun with.
      if (args.size !== file.size) return { ok: false, error: 'size-mismatch' };
      assert.equal(file.length, args.size, 'finish only once every byte is written');
      return { ok: true, handle: args.handle, displayName: 'build.bin', size: args.size };
    }
    if (method === 'fileSaveAbort') return { ok: true, handle: args.handle };
    if (method === 'fileSaveShare') return { ok: true, shared: true };
    return null;
  };
  return { call, calls, files, methods: () => calls.map(([method]) => method) };
}

/** A PC whose leases serve `size` bytes, or lease n `sizes[n]` (the last for every later one), of version `versions[n]`.
 *  `serve(lease, offset, length)` may answer, hold or fail one range read. `raw`: its answers carry their bytes as a
 *  binary-record session does. */
function fakeHost({ size, sizes = [size], rangeMaxBytes = 4 * MiB, versions = [V1], serve, raw = false } = {}) {
  const calls = [];
  let leases = 0;
  const leaseVersion = new Map();
  const leaseSize = new Map();
  const nth = (list) => list[Math.min(leases, list.length - 1)];
  const api = {
    available: () => true,
    authorize: async (request) => {
      calls.push(['authorize', request.purpose]);
      return {
        grantId: transferId(900 + leases),
        name: 'build.bin',
        size: nth(sizes),
        mime: 'application/octet-stream',
        version: nth(versions),
        expiresAt: 0,
      };
    },
    begin: async () => {
      const version = nth(versions);
      const leased = nth(sizes);
      leases += 1;
      const id = transferId(leases);
      leaseVersion.set(id, version);
      leaseSize.set(id, leased);
      calls.push(['begin', id]);
      return {
        transferId: id,
        name: 'build.bin',
        size: leased,
        mime: 'application/octet-stream',
        version,
        expiresAt: 0,
        rangeMaxBytes,
      };
    },
    readRange: async (id, offset, length, version) => {
      calls.push(['range', id, offset]);
      const end = leaseSize.get(id);
      const answer = () => {
        const data = bytes(offset, Math.min(length, end - offset));
        return {
          transferId: id,
          offset,
          length: data.length,
          data: raw ? new Uint8Array(data) : data.toString('base64'),
          version,
          eof: offset + data.length >= end,
        };
      };
      return serve ? serve({ id, version: leaseVersion.get(id) }, offset, length, answer) : answer();
    },
    finish: async (id) => {
      calls.push(['finish', id]);
      return { transferId: id, size: leaseSize.get(id), version: leaseVersion.get(id) };
    },
    abort: async (id) => {
      calls.push(['abort', id]);
      return true;
    },
  };
  return { api, calls, methods: () => calls.map(([method]) => method) };
}

function environment(api, native, reconnected) {
  return {
    api,
    sink: async () => ({ kind: 'native', call: native.call }),
    laneUrl: () => null,
    probeLane: async () => 'unavailable',
    readLane: async () => {
      throw new Error('no lane');
    },
    deliver: async () => 'saved',
    ...(reconnected ? { reconnected } : {}),
  };
}

/** The relay: every call written goes out at once and its answer comes back one round trip later. A round trip is
 *  counted each time the page has nothing more to send and waits for the answers it sent. */
function relay(answer, { reverse = false } = {}) {
  const pending = [];
  let rounds = 0;
  let peak = 0;
  const client = {
    // A round trip is 200 ms of the clock the window reads.
    bulkReads: new LinkWindow(4 * MiB, () => rounds * 200),
    call(method, params) {
      assert.equal(method, 'transfer/readRange');
      return new Promise((resolve) => {
        pending.push(() => resolve(answer(params)));
        peak = Math.max(peak, pending.length);
      });
    },
  };
  return {
    host: { client: () => client, transferProgress: () => {} },
    rounds: () => rounds,
    peak: () => peak,
    async drive(settled) {
      while (!settled()) {
        await tick();
        if (!pending.length) continue;
        rounds += 1;
        const out = pending.splice(0);
        for (const deliver of reverse ? out.reverse() : out) deliver();
      }
    },
  };
}

/** The phone's `fileDownloadRange` adapter over `net`, as the PC's leases answer it page by page. */
function adapterApi(api, net) {
  return {
    ...api,
    readRange: (id, offset, length, version) =>
      adapter.calls.fileDownloadRange([id, offset, length, version], net.host),
  };
}

function pageAnswer(size, content, raw = false) {
  const zeros = new Map();
  return ({ transferId: id, offset, length, version }) => {
    const count = Math.min(length, size - offset);
    let data;
    if (raw) data = new Uint8Array(content ? bytes(offset, count) : count);
    else if (content) data = bytes(offset, count).toString('base64');
    else {
      if (!zeros.has(count)) zeros.set(count, Buffer.alloc(count).toString('base64'));
      data = zeros.get(count);
    }
    return { transferId: id, offset, length: count, data, version, eof: offset + count >= size };
  };
}

async function runOver(net, env) {
  let settled = false;
  const outcome = runFileDownload(env, SOURCE, { signal: new AbortController().signal }).finally(() => {
    settled = true;
  });
  await net.drive(() => settled);
  return outcome;
}

test('a 100 MB file reaches the phone in a few dozen round trips, not one per 180 KiB page', async () => {
  const size = 100 * 1000 * 1000;
  const host = fakeHost({ size });
  const net = relay(pageAnswer(size, false));
  const native = fakeNative({ keep: false });
  const outcome = await runOver(net, environment(adapterApi(host.api, net), native));
  assert.equal(outcome.result, 'shared');
  assert.equal(native.files.get('h1').length, size);
  // One 180 KiB page at a time took 573 round trips here (0.2 s each: about 115 s).
  const ranges = Math.ceil(size / MiB);
  assert.ok(
    // The window opens to the four ranges over the first few.
    net.rounds() <= Math.ceil(ranges / FILE_DOWNLOAD_RANGES_IN_FLIGHT) + 6,
    `${net.rounds()} round trips for ${ranges} ranges`
  );
  // Bounded: at most this many 180 KiB pages are out at once, whatever the size.
  assert.ok(net.peak() <= FILE_DOWNLOAD_RANGES_IN_FLIGHT * 6, `peak ${net.peak()} pages in flight`);
});

test('pages and ranges answered out of order are written to the file in order', async () => {
  const size = 3 * MiB + 7;
  const host = fakeHost({ size });
  const net = relay(pageAnswer(size, true), { reverse: true });
  const native = fakeNative();
  await runOver(net, environment(adapterApi(host.api, net), native));
  const writes = native.calls.filter(([method]) => method === 'fileSaveWrite').map(([, args]) => args.offset);
  assert.deepEqual(writes, [0, MiB, 2 * MiB, 3 * MiB]);
  assert.ok(Buffer.concat(native.files.get('h1').chunks).equals(bytes(0, size)));
});

test('a cancel with ranges in flight aborts the native file and the lease, and reads nothing more', {
  timeout: 10_000,
}, async () => {
  const held = [];
  let full;
  const budgetOut = new Promise((resolve) => {
    full = resolve;
  });
  const host = fakeHost({
    size: 8 * MiB,
    serve: (_lease, _offset, _length, answer) =>
      new Promise((resolve) => {
        held.push(() => resolve(answer()));
        if (held.length === FILE_DOWNLOAD_RANGES_IN_FLIGHT) full();
      }),
  });
  const native = fakeNative();
  const controller = new AbortController();
  const pending = runFileDownload(environment(host.api, native), SOURCE, { signal: controller.signal });
  await budgetOut;
  controller.abort();
  await assert.rejects(pending, FileDownloadCancelledError);
  const reads = host.calls.filter(([method]) => method === 'range').length;
  for (const release of held.splice(0)) release();
  await tick();
  assert.equal(reads, FILE_DOWNLOAD_RANGES_IN_FLIGHT, 'never more than the budget in flight');
  assert.equal(host.calls.filter(([method]) => method === 'range').length, reads, 'nothing read after the cancel');
  assert.deepEqual(
    native.calls.find(([method]) => method === 'fileSaveAbort'),
    ['fileSaveAbort', { handle: 'h1' }]
  );
  assert.ok(host.calls.some(([method, id]) => method === 'abort' && id === transferId(1)));
  assert.ok(!host.methods().includes('finish'));
  assert.ok(!native.methods().includes('fileSaveFinish'));
});

/** A first lease that dies with the connection after `cut` bytes: reads past it fail as interrupted, and once the
 *  phone is back the PC no longer knows it (`expired`). */
function cutLease(cut, { connected }) {
  return (lease, offset, _length, answer) => {
    if (lease.id !== transferId(1) || offset < cut) return answer();
    throw connected()
      ? new FileDownloadError('expired', 'This download is no longer available.')
      : remoteConnectionInterruptedError();
  };
}

test('a lost connection keeps the partial file and continues it from its offset on a new lease of the same version', {
  timeout: 10_000,
}, async () => {
  const size = 5 * MiB + 3;
  let back = false;
  let asked;
  const waited = new Promise((resolve) => {
    asked = resolve;
  });
  const host = fakeHost({ size, rangeMaxBytes: MiB, serve: cutLease(2 * MiB, { connected: () => back }) });
  const native = fakeNative();
  const reconnected = () =>
    new Promise((resolve) =>
      asked(() => {
        back = true;
        resolve(true);
      })
    );
  const pending = runFileDownload(environment(host.api, native, reconnected), SOURCE, {
    signal: new AbortController().signal,
  });
  pending.catch(() => undefined);
  const waiting = await Promise.race([
    waited,
    pending.then(
      () => null,
      () => null
    ),
  ]);
  assert.ok(waiting, 'the download waits for the connection instead of failing');
  // Waiting for the connection: the partial file stays, nothing is finished or released.
  assert.equal(native.files.get('h1').length, 2 * MiB);
  assert.ok(!native.methods().includes('fileSaveAbort'));
  assert.ok(!native.methods().includes('fileSaveFinish'));
  waiting();
  const outcome = await pending;
  assert.equal(outcome.result, 'shared');
  assert.deepEqual(
    native.methods().filter((method) => method === 'fileSaveBegin'),
    ['fileSaveBegin']
  );
  assert.ok(!native.methods().includes('fileSaveAbort'));
  assert.ok(Buffer.concat(native.files.get('h1').chunks).equals(bytes(0, size)));
  const resumed = host.calls
    .filter(([method, id]) => method === 'range' && id === transferId(2))
    .map(([, , offset]) => offset);
  assert.equal(resumed[0], 2 * MiB, 'the new lease is read from the bytes already written');
  assert.ok(
    !host.calls.some(([method]) => method === 'abort'),
    'the lease the PC ended with the connection is not released by the phone'
  );
  assert.deepEqual(host.calls.at(-1), ['finish', transferId(2)]);
});

test('a file that changed while the phone was away starts over from zero in a new native file', async () => {
  const size = 3 * MiB;
  let back = false;
  const host = fakeHost({
    size,
    rangeMaxBytes: MiB,
    versions: [V1, V2],
    serve: cutLease(MiB, { connected: () => back }),
  });
  const native = fakeNative();
  const reconnected = async () => {
    back = true;
    return true;
  };
  await runFileDownload(environment(host.api, native, reconnected), SOURCE, { signal: new AbortController().signal });
  assert.deepEqual(
    native.calls.find(([method]) => method === 'fileSaveAbort'),
    ['fileSaveAbort', { handle: 'h1' }]
  );
  const second = native.calls.filter(([method, args]) => method === 'fileSaveWrite' && args.handle === 'h2');
  assert.equal(second[0][1].offset, 0);
  assert.ok(Buffer.concat(native.files.get('h2').chunks).equals(bytes(0, size)));
  assert.deepEqual(native.calls.find(([method]) => method === 'fileSaveFinish')[1], { handle: 'h2', size });
});

test('a file reported changed mid-way starts over from zero on a new lease instead of failing', async () => {
  const size = 3 * MiB;
  const host = fakeHost({
    size,
    rangeMaxBytes: MiB,
    versions: [V1, V2],
    serve: (lease, offset, _length, answer) => {
      if (lease.id === transferId(1) && offset >= MiB)
        throw new FileDownloadError('changed', 'The file changed on the host.');
      return answer();
    },
  });
  const native = fakeNative();
  const outcome = await runFileDownload(environment(host.api, native), SOURCE, {
    signal: new AbortController().signal,
  });
  assert.equal(outcome.result, 'shared');
  assert.deepEqual(
    host.methods().filter((method) => method === 'authorize' || method === 'begin'),
    ['authorize', 'begin', 'authorize', 'begin']
  );
  assert.ok(!host.calls.some(([method]) => method === 'abort'), 'the changed lease is not released by the phone');
  assert.deepEqual(
    native.calls.find(([method]) => method === 'fileSaveAbort'),
    ['fileSaveAbort', { handle: 'h1' }]
  );
  assert.equal(
    native.calls.filter(([method, args]) => method === 'fileSaveWrite' && args.handle === 'h2')[0][1].offset,
    0
  );
  assert.ok(Buffer.concat(native.files.get('h2').chunks).equals(bytes(0, size)));
  assert.deepEqual(host.calls.at(-1), ['finish', transferId(2)]);
});

test('a call dropped while the state still reads connected waits for the next synced connection instead of looping', {
  timeout: 10_000,
}, async (t) => {
  installTestDom(t, { html: '<!doctype html><html><body></body></html>', expose: ['Event'] });
  setRemoteConnectionState('connected');
  const size = 3 * MiB;
  let back = false;
  let drops = 0;
  let dropped;
  const firstDrop = new Promise((resolve) => {
    dropped = resolve;
  });
  const host = fakeHost({
    size,
    rangeMaxBytes: MiB,
    serve: async (_lease, offset, _length, answer) => {
      await tick();
      if (back || offset < MiB) return answer();
      drops += 1;
      dropped();
      throw remoteConnectionInterruptedError();
    },
  });
  const native = fakeNative();
  const controller = new AbortController();
  t.after(() => controller.abort());
  const { connectionMark, reconnected } = defaultFileDownloadEnvironment();
  const env = { ...environment(host.api, native), connectionMark, reconnected };
  const pending = runFileDownload(env, SOURCE, { signal: controller.signal });
  pending.catch(() => undefined);
  await firstDrop;
  for (let i = 0; i < 50; i += 1) await tick();
  assert.ok(drops <= FILE_DOWNLOAD_RANGES_IN_FLIGHT, `${drops} reads failed before the connection came back`);
  assert.ok(!native.methods().includes('fileSaveAbort'));
  back = true;
  window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT));
  const outcome = await pending;
  assert.equal(outcome.result, 'shared');
  assert.ok(Buffer.concat(native.files.get('h1').chunks).equals(bytes(0, size)));
  assert.ok(!host.calls.some(([method]) => method === 'abort'));
});

test('a download waiting out a late read wakes when a resumed session makes the connection usable again', {
  timeout: 10_000,
}, async (t) => {
  installTestDom(t, { html: '<!doctype html><html><body></body></html>', expose: ['Event'] });
  setRemoteConnectionState('connected');
  const size = 3 * MiB;
  let late = true;
  let timedOut;
  const firstTimeout = new Promise((resolve) => {
    timedOut = resolve;
  });
  const host = fakeHost({
    size,
    rangeMaxBytes: MiB,
    serve: async (_lease, offset, _length, answer) => {
      await tick();
      if (!late || offset < MiB) return answer();
      // The phone went to the background with this read out: its deadline passes while the connection is dialed again.
      setRemoteConnectionState('connecting');
      timedOut();
      throw remoteCallTimeoutError();
    },
  });
  const native = fakeNative();
  const controller = new AbortController();
  t.after(() => controller.abort());
  const { connectionMark, reconnected } = defaultFileDownloadEnvironment();
  const env = { ...environment(host.api, native), connectionMark, reconnected };
  const pending = runFileDownload(env, SOURCE, { signal: controller.signal });
  pending.catch(() => undefined);
  await firstTimeout;
  for (let i = 0; i < 20; i += 1) await tick();
  assert.ok(!native.methods().includes('fileSaveFinish'), 'the download waits for the connection');
  late = false;
  // What phone-boot.ts `resumed` does: the kept session goes on over a new leg, with no sync and no ready event.
  setRemoteConnectionState('connected');
  const outcome = await pending;
  assert.equal(outcome.result, 'shared');
  assert.ok(Buffer.concat(native.files.get('h1').chunks).equals(bytes(0, size)));
  assert.ok(!host.calls.some(([method]) => method === 'abort'));
});

test('a failure that cannot be resumed aborts the partial file and never finishes it', async () => {
  for (const failure of [
    () => new FileDownloadError('changed', 'The file changed on the host.'),
    // Late, never reconnected, nothing gained: not retried in a loop.
    () => remoteCallTimeoutError(),
  ]) {
    const host = fakeHost({
      size: 4 * MiB,
      rangeMaxBytes: MiB,
      serve: (_lease, offset, _length, answer) => {
        if (offset >= 2 * MiB) throw failure();
        return answer();
      },
    });
    const native = fakeNative();
    const reconnected = async () => false;
    const error = await runFileDownload(environment(host.api, native, reconnected), SOURCE, {
      signal: new AbortController().signal,
    }).catch((reason) => reason);
    assert.equal(error.message, failure().message);
    assert.ok(native.methods().includes('fileSaveAbort'));
    assert.ok(!native.methods().includes('fileSaveFinish'));
    assert.ok(!host.methods().includes('finish'));
    assert.ok(host.methods().includes('abort'));
  }
});

test('raw pages from a binary-record session join and reach the native file in order, and also a Blob', async () => {
  const size = 3 * MiB + 7;
  const host = fakeHost({ size });
  const net = relay(pageAnswer(size, true, true), { reverse: true });
  const native = fakeNative();
  await runOver(net, environment(adapterApi(host.api, net), native));
  assert.deepEqual(
    native.calls.filter(([method]) => method === 'fileSaveWrite').map(([, args]) => args.offset),
    [0, MiB, 2 * MiB, 3 * MiB]
  );
  assert.ok(Buffer.concat(native.files.get('h1').chunks).equals(bytes(0, size)));

  const blobNet = relay(pageAnswer(size, true, true), { reverse: true });
  let delivered;
  const env = {
    ...environment(adapterApi(fakeHost({ size }).api, blobNet), native),
    sink: async () => ({ kind: 'browser' }),
    deliver: async (target) => {
      delivered = target;
      return 'saved';
    },
  };
  await runOver(blobNet, env);
  assert.ok(
    Buffer.from(await delivered.blob.arrayBuffer()).equals(bytes(0, size)),
    'the Blob holds the bytes as they came'
  );
});

test('raw ranges resume from their offset after a lost connection, and a changed file starts over, as with base64', {
  timeout: 10_000,
}, async () => {
  const size = 5 * MiB + 3;
  let back = false;
  const host = fakeHost({ size, rangeMaxBytes: MiB, raw: true, serve: cutLease(2 * MiB, { connected: () => back }) });
  const native = fakeNative();
  const reconnected = async () => {
    back = true;
    return true;
  };
  const outcome = await runFileDownload(environment(host.api, native, reconnected), SOURCE, {
    signal: new AbortController().signal,
  });
  assert.equal(outcome.result, 'shared');
  assert.ok(!native.methods().includes('fileSaveAbort'), 'the partial file is kept');
  assert.ok(Buffer.concat(native.files.get('h1').chunks).equals(bytes(0, size)));
  assert.equal(
    host.calls.find(([method, id]) => method === 'range' && id === transferId(2))[2],
    2 * MiB,
    'the new lease is read from the bytes already written'
  );

  back = false;
  const changed = fakeHost({
    size: 3 * MiB,
    rangeMaxBytes: MiB,
    raw: true,
    versions: [V1, V2],
    serve: cutLease(MiB, { connected: () => back }),
  });
  const again = fakeNative();
  await runFileDownload(environment(changed.api, again, reconnected), SOURCE, { signal: new AbortController().signal });
  assert.deepEqual(
    again.calls.find(([method]) => method === 'fileSaveAbort'),
    ['fileSaveAbort', { handle: 'h1' }]
  );
  assert.ok(Buffer.concat(again.files.get('h2').chunks).equals(bytes(0, 3 * MiB)), 'started over from zero');
});

test('download ranges run beside each other in their own lane, up to the in-flight budget', {
  timeout: 10_000,
}, async () => {
  const queue = createRemoteCallQueue();
  const releases = [];
  let running = 0;
  let peak = 0;
  let full;
  const budgetOut = new Promise((resolve) => {
    full = resolve;
  });
  const range = () =>
    queue.run('fileDownloadRange', async () => {
      running += 1;
      peak = Math.max(peak, running);
      if (running === FILE_DOWNLOAD_RANGES_IN_FLIGHT) full();
      await new Promise((resolve) => releases.push(resolve));
      running -= 1;
    });
  const ranges = Array.from({ length: FILE_DOWNLOAD_RANGES_IN_FLIGHT + 2 }, range);
  // A screen read does not wait behind the download.
  await queue.run('listProjects', async () => {});
  await budgetOut;
  assert.equal(peak, FILE_DOWNLOAD_RANGES_IN_FLIGHT);
  while (releases.length) {
    releases.shift()();
    await tick();
  }
  await Promise.all(ranges);
  assert.equal(peak, FILE_DOWNLOAD_RANGES_IN_FLIGHT);
});

/** The changed file on the PC: lease 1's reads past `cut` fail `changed`, so the download takes a new lease. */
const changedAfter = (cut) => (lease, offset, _length, answer) => {
  if (lease.id === transferId(1) && offset >= cut)
    throw new FileDownloadError('changed', 'The file changed on the host.');
  return answer();
};

test('a native file restarted on a renewed lease of another size is begun and finished at the new size', async () => {
  for (const renewed of [2 * MiB + 5, 4 * MiB + 9]) {
    const host = fakeHost({
      sizes: [3 * MiB, renewed],
      rangeMaxBytes: MiB,
      versions: [V1, V2],
      serve: changedAfter(MiB),
    });
    const native = fakeNative();
    const outcome = await runFileDownload(environment(host.api, native), SOURCE, {
      signal: new AbortController().signal,
    });
    assert.equal(outcome.result, 'shared');
    assert.equal(outcome.size, renewed);
    const begins = native.calls.filter(([method]) => method === 'fileSaveBegin').map(([, args]) => args.size);
    assert.deepEqual(begins, [3 * MiB, renewed], 'the replacement file is begun at the renewed size');
    assert.deepEqual(native.calls.find(([method]) => method === 'fileSaveFinish')[1], { handle: 'h2', size: renewed });
    assert.ok(Buffer.concat(native.files.get('h2').chunks).equals(bytes(0, renewed)));
  }
});

test('a browser download whose file grew past the memory ceiling on a renewed lease is not read into memory', async () => {
  const host = fakeHost({
    sizes: [20 * MiB, 33 * MiB],
    versions: [V1, V2],
    serve: changedAfter(4 * MiB),
  });
  const delivered = [];
  const env = {
    ...environment(host.api, fakeNative()),
    sink: async () => ({ kind: 'browser' }),
    deliver: async (target) => {
      delivered.push(target);
      return 'saved';
    },
  };
  await assert.rejects(
    runFileDownload(env, SOURCE, { signal: new AbortController().signal }),
    (error) => error.reason === 'browser-too-large'
  );
  assert.deepEqual(delivered, []);
  assert.ok(
    !host.calls.some(([method, id]) => method === 'range' && id === transferId(2)),
    'nothing of the larger file is read'
  );
  assert.ok(
    host.calls.some(([method, id]) => method === 'abort' && id === transferId(2)),
    'its lease is released'
  );

  // With the media lane the larger file goes to the browser as the first start would send it.
  const laned = fakeHost({ sizes: [20 * MiB, 33 * MiB], versions: [V1, V2] });
  const urls = [];
  const laneEnv = {
    ...env,
    api: laned.api,
    laneUrl: (transfer) => `lane:${transfer.transferId}`,
    probeLane: async () => 'ok',
    readLane: async (url, offset, length) => {
      urls.push([url, offset]);
      if (offset >= 4 * MiB) throw new FileDownloadError('changed', 'The file changed on the host.');
      return new Uint8Array(bytes(offset, length)).buffer;
    },
  };
  delivered.length = 0;
  const outcome = await runFileDownload(laneEnv, SOURCE, { signal: new AbortController().signal });
  assert.deepEqual(outcome.destination, 'lane');
  assert.deepEqual(outcome.result, 'started');
  assert.equal(outcome.size, 33 * MiB);
  assert.deepEqual(delivered, [{ url: `lane:${transferId(2)}` }]);
  assert.ok(!urls.some(([url]) => url === `lane:${transferId(2)}`), 'the page reads nothing of the larger file');
});

/** The worker's answer to a lane window: `cut` breaks the body after its 206 (the media client closed with the connection) or
 *  answers 502/503 (the worker while the connection is down). */
function laneWorker(size) {
  const asked = [];
  let failure = null;
  const fetch = async (_url, init) => {
    const [, from, to] = /bytes=(\d+)-(\d+)/.exec(init.headers.Range);
    const offset = Number(from);
    const length = Number(to) - offset + 1;
    asked.push(offset);
    if (failure && offset >= 4 * MiB) {
      if (failure !== 'body') return new Response(null, { status: failure });
      const half = bytes(offset, length >> 1);
      return new Response(
        new ReadableStream({
          start(controller) {
            controller.enqueue(new Uint8Array(half));
            controller.error(new TypeError('Media window failed.'));
          },
        }),
        { status: 206 }
      );
    }
    assert.ok(offset + length <= size);
    return new Response(new Uint8Array(bytes(offset, length)), { status: 206 });
  };
  return {
    fetch,
    asked,
    fail: (kind) => {
      failure = kind;
    },
  };
}

test('a lane window cut off after its 206, or answered 502/503 while the connection is down, resumes from the bytes written', {
  timeout: 10_000,
}, async (t) => {
  const size = 10 * MiB + 3;
  let worker;
  installTestDom(t, {
    html: '<!doctype html><html><body></body></html>',
    globals: { fetch: (url, init) => worker.fetch(url, init) },
  });
  for (const failure of ['body', 502, 503]) {
    worker = laneWorker(size);
    let back = false;
    const host = fakeHost({
      size,
      rangeMaxBytes: MiB,
      // While the connection is down the RPC path fails as interrupted.
      serve: (_lease, _offset, _length, answer) => {
        if (!back) throw remoteConnectionInterruptedError();
        return answer();
      },
    });
    const native = fakeNative();
    worker.fail(failure);
    const reconnected = async () => {
      back = true;
      worker.fail(null);
      return true;
    };
    const env = {
      ...environment(host.api, native, reconnected),
      laneUrl: (transfer) => `https://mixdog.test/media/${transfer.transferId}`,
      probeLane: async () => 'ok',
      readLane: defaultFileDownloadEnvironment().readLane,
    };
    const outcome = await runFileDownload(env, SOURCE, { signal: new AbortController().signal });
    assert.equal(outcome.result, 'shared', String(failure));
    assert.deepEqual(
      native.methods().filter((method) => method === 'fileSaveBegin'),
      ['fileSaveBegin'],
      String(failure)
    );
    assert.ok(!native.methods().includes('fileSaveAbort'), 'the partial file is kept');
    assert.ok(Buffer.concat(native.files.get('h1').chunks).equals(bytes(0, size)), String(failure));
    assert.ok(!host.calls.some(([method]) => method === 'abort'), 'the lease is not released');
    assert.deepEqual(
      host.methods().filter((method) => method === 'begin'),
      ['begin'],
      'the same lease is read on'
    );
    assert.equal(worker.asked.at(-2), 4 * MiB, 'the lane is read again from the bytes already written');
  }
});
