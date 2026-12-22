// Bulk pages paced to their link: the link stays full, and a message sent after them waits behind about a quarter second of bytes.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import type { TransportSink } from '../src/api.ts';
import { connect } from '../src/client.ts';
import { LinkWindow } from '../src/link-window.ts';

const KB = 1024;
const MB = 1024 * KB;
const FIRST_WINDOW = 192 * KB;

/** One pipe of `mbps` in virtual time: a page asked for is delivered behind the bytes asked for before it, `rttMs` after it was. */
function link(speed: number, rttMs: number) {
  const arrivals: Array<{ at: number; arrive(): void }> = [];
  let mbps = speed;
  let now = 0;
  let free = 0;
  let out = 0;
  let longestWait = 0;
  let peak = 0;
  return {
    now: () => now,
    idle: (ms: number) => {
      now += ms;
    },
    speed: (to: number) => {
      mbps = to;
    },
    /** Since asked last: the longest a message sent right behind a page would have waited for the bytes ahead of it, and the most bytes
     *  on their way at once. */
    worst: () => {
      const worst = { wait: longestWait, out: peak };
      longestWait = 0;
      peak = 0;
      return worst;
    },
    page<T>(bytes: number, answer: T): Promise<T> {
      free = Math.max(free, now + rttMs) + bytes / ((mbps * 1e6) / 8 / 1000);
      longestWait = Math.max(longestWait, free - now - rttMs);
      out += bytes;
      peak = Math.max(peak, out);
      return new Promise((resolve) =>
        arrivals.push({
          at: free,
          arrive: () => {
            out -= bytes;
            resolve(answer);
          },
        })
      );
    },
    async run<T>(work: Promise<T>): Promise<T> {
      let done = false;
      const ended = work.finally(() => {
        done = true;
      });
      ended.catch(() => undefined);
      while (!done) {
        await new Promise((resolve) => setImmediate(resolve));
        const next = arrivals.shift();
        if (next) {
          now = next.at;
          next.arrive();
        }
      }
      return ended;
    },
  };
}

/** A window fitted to `pipe`, whose answers say what they took on the wire. */
function fittedTo(pipe: ReturnType<typeof link>, most = 4 * MB) {
  const leg = { name: 1 };
  const window = new LinkWindow(most, pipe.now, (answer) => (answer as { bytes: number }).bytes);
  window.carriedBy(() => leg.name);
  const read = (length: number, share = 1, signal?: AbortSignal) =>
    window.pages(
      0,
      length,
      MB,
      (offset, asked) => pipe.page(asked * share, { offset, length: asked, bytes: asked * share }),
      signal ? { signal } : {}
    );
  return { leg, read };
}

for (const { mbps, rttMs } of [
  { mbps: 4, rttMs: 150 },
  { mbps: 20, rttMs: 60 },
  { mbps: 20, rttMs: 600 },
  { mbps: 200, rttMs: 5 },
]) {
  test(`${mbps} Mbit/s, ${rttMs} ms: two reads share a full link and hold a later message for a moment`, async () => {
    const pipe = link(mbps, rttMs);
    const { read } = fittedTo(pipe);
    const [first, second] = await pipe.run(Promise.all([read(6 * MB), read(2 * MB)]));
    for (const [pages, bytes] of [
      [first, 6 * MB],
      [second, 2 * MB],
    ] as const) {
      let next = 0;
      for (const page of pages) {
        assert.equal(page.offset, next, 'pages follow each other, answers in the order asked');
        next += page.length;
      }
      assert.equal(next, bytes);
    }
    const { wait } = pipe.worst();
    assert.ok(wait <= Math.max(400, rttMs), `a later message waits ${Math.round(wait)} ms`);
    const bare = (8 * MB) / ((mbps * 1e6) / 8 / 1000);
    // The first window is small, so the first round trips do not fill a long link.
    assert.ok(
      pipe.now() <= bare * 1.05 + 6 * rttMs,
      `${Math.round(pipe.now())} ms for ${Math.round(bare)} ms of bytes`
    );
  });
}

test('a link that slows down is given less, and one that speeds up more', async () => {
  const pipe = link(40, 50);
  const { read } = fittedTo(pipe);
  const out: number[] = [];
  for (const [mbps, bytes] of [
    [40, 16 * MB],
    [2, 2 * MB],
    [2, MB],
    [40, 16 * MB],
  ] as const) {
    pipe.speed(mbps);
    await pipe.run(read(bytes));
    out.push(pipe.worst().out);
  }
  const [fast, , slow, again] = out as [number, number, number, number];
  assert.ok(fast > MB, `${fast} on their way at 40 Mbit/s`);
  assert.ok(slow < 200 * KB, `${slow} at 2 Mbit/s`);
  assert.ok(again > MB, `${again} at 40 Mbit/s again`);
});

test('what crosses is what counts: bytes that do not shrink, sent after a text that shrank to a tenth, fit the same link', async () => {
  const pipe = link(4, 150);
  const { read } = fittedTo(pipe);
  await pipe.run(read(6 * MB, 0.1));
  pipe.worst();
  await pipe.run(read(2 * MB));
  const { wait } = pipe.worst();
  assert.ok(wait <= 500, `a later message waits ${Math.round(wait)} ms`);
});

test('another link, or one that idled, is learned anew', async () => {
  const pipe = link(20, 60);
  const { leg, read } = fittedTo(pipe);
  await pipe.run(read(8 * MB));
  assert.ok(pipe.worst().out > 2 * FIRST_WINDOW);
  leg.name = 2;
  await pipe.run(read(FIRST_WINDOW + MB));
  const [first] = await pipe.run(read(MB));
  assert.ok(first && first.length > 48 * KB, 'the new link is learned as the last was');
  pipe.idle(600);
  const pages = await pipe.run(read(MB));
  assert.equal(pages[0]?.length, 48 * KB, 'after a pause the first page is the smallest again');
});

test('pages out when the link changes cross the new one first, and say nothing of its round trip', async () => {
  const pipe = link(4, 150);
  const { leg, read } = fittedTo(pipe);
  await pipe.run(read(4 * MB));
  const long = read(4 * MB);
  await new Promise((resolve) => setImmediate(resolve));
  assert.ok(pipe.worst().out >= FIRST_WINDOW);
  leg.name = 2;
  pipe.speed(2);
  await pipe.run(long);
  const { out } = pipe.worst();
  assert.ok(out <= 1.1 * FIRST_WINDOW, `${out} on their way at 2 Mbit/s`);
});

test('a cancelled read asks for no more, and the read that replaces it goes ahead of its pages', async () => {
  const pipe = link(4, 150);
  const { read } = fittedTo(pipe);
  const cancel = new AbortController();
  const old = read(8 * MB, 1, cancel.signal);
  const outcome = old.then(
    () => 'read',
    (error: Error) => error.name
  );
  await new Promise((resolve) => setImmediate(resolve));
  cancel.abort();
  const pages = await pipe.run(read(MB));
  assert.equal(await outcome, 'AbortError');
  assert.equal(
    pages.reduce((sum, page) => sum + page.length, 0),
    MB
  );
  // The four pages out when it was cancelled are ahead of the new read, and no more of them.
  const bare = (MB + FIRST_WINDOW) / 500;
  assert.ok(pipe.now() <= bare * 1.05 + 5 * 150, `${Math.round(pipe.now())} ms for ${Math.round(bare)} ms of bytes`);
  await assert.rejects(read(MB, 1, cancel.signal), { name: 'AbortError' });
});

test('the end is where the caller sees it, a failed page is the outcome, and nothing is asked for after either', async () => {
  const pipe = link(20, 60);
  const window = new LinkWindow(4 * MB, pipe.now);
  window.carriedBy(() => 1);
  let asked = 0;
  const answers = await pipe.run(
    window.pages(
      0,
      8 * MB,
      MB,
      (offset, length) => {
        asked += 1;
        return pipe.page(length, offset === 48 * KB ? 10 : length);
      },
      { last: (bytes, length) => bytes < length }
    )
  );
  assert.equal(answers[1], 10);
  assert.ok(asked <= 6, `${asked} pages asked, those out when the end was seen`);
  let failed = 0;
  await assert.rejects(
    window.pages(0, 8 * MB, MB, async (offset) => {
      failed += 1;
      throw new Error(`page ${offset}`);
    }),
    /page 0/
  );
  assert.ok(failed <= 5);
  // The window is free again.
  assert.equal((await window.pages(0, 10, MB, async (_offset, length) => length))[0], 10);
});

test('without a link to fit, pages are as long as they may be and as many at once as the budget holds', async () => {
  for (const [most, atOnce] of [
    [0, 1],
    [25, 2],
  ] as const) {
    const window = new LinkWindow(most, () => 0);
    let out = 0;
    let peak = 0;
    const lengths = await window.pages(0, 40, 10, async (_offset, length) => {
      out += 1;
      peak = Math.max(peak, out);
      await new Promise((resolve) => setImmediate(resolve));
      out -= 1;
      return length;
    });
    assert.deepEqual(lengths, [10, 10, 10, 10]);
    assert.equal(peak, atOnce);
  }
});

const options = JSON.parse(readFileSync(new URL('../conformance/options.json', import.meta.url), 'utf8'));

/** A client whose core answers every `blob/read` and `blob/put` in the next turn; `leg` makes its transport one over a network. */
async function clientOver(leg?: { name: number }) {
  const asked: Array<{ offset: number; length: number }> = [];
  const sinks: TransportSink[] = [];
  /** The bytes of an upload sent before its first answer. */
  const up = { first: 0, answered: false };
  /** What a lost connection waits for before it dials again. */
  let redial = Promise.resolve();
  const connector = {
    async open(_target: unknown, sink: TransportSink) {
      sinks.push(sink);
      const take = (frame: Record<string, unknown>) => {
        const { id, method, params } = frame as { id?: number; method: string; params: Record<string, number> };
        if (id === undefined) return;
        const { offset = 0, length = 0 } = params;
        if (method === 'blob/read') asked.push({ offset, length });
        const uploaded = (frame.params as { bytesB64?: Uint8Array }).bytesB64?.byteLength ?? 0;
        if (!up.answered) up.first += uploaded;
        const result =
          method === 'initialize'
            ? options.initializeResult
            : method === 'blob/read'
              ? { bytesB64: new Uint8Array(length) }
              : {};
        setImmediate(() => {
          if (uploaded) up.answered = true;
          sink.message?.({ id, result }, length);
        });
      };
      return {
        send: (text: string) => take(JSON.parse(text)),
        sendValue: take,
        ...(leg ? { link: () => leg.name } : {}),
        close() {},
      };
    },
  };
  const client = await connect({
    target: { id: 'local' },
    connector,
    clientInfo: options.clientInfo,
    capabilities: options.capabilities,
    clock: { sleep: () => redial },
    random: () => options.jitterUnit,
    ladder: options.ladder,
  });
  const read = async (bytes: number) => {
    asked.length = 0;
    await client.readBlob({ blob: { digest: `sha256:${'a'.repeat(64)}`, bytes, mediaType: 'image/png' } });
    return asked.map(({ length }) => length);
  };
  /** Ends the connection; the next is dialed once `until` settles. */
  const drop = (until = Promise.resolve()) => {
    redial = until;
    sinks.at(-1)?.closed(1006, '');
  };
  return { client, read, up, drop };
}

test('a port of this computer reads a blob in whole pages, one after the other', async () => {
  const { client, read } = await clientOver();
  assert.deepEqual(await read(2 * MB + 5), [MB, MB, 5]);
  client.close();
});

test('a connection over a network fits its pages to the link, and starts anew with each connection', async () => {
  const { client, read, drop } = await clientOver({ name: 1 });
  assert.equal((await read(8 * MB))[0], 48 * KB);
  assert.ok((await read(8 * MB))[0] === MB, 'the fast link was learned');
  const back = new Promise<void>((resolve) => {
    client.on((event) => {
      if (event.type === 'status' && event.status.state === 'ready') resolve();
    });
  });
  drop();
  await back;
  assert.equal((await read(8 * MB))[0], 48 * KB);
  client.close();
});

test('a blob asked for while there is no connection is fitted to the link it then goes over; a port of this computer stays as it is', async () => {
  for (const leg of [{ name: 1 }, undefined]) {
    const { client, read, up, drop } = await clientOver(leg);
    await client.putBlob(new Uint8Array(8 * MB), 'image/png');
    await read(8 * MB);
    for (const lost of ['before the call', 'while it hashes']) {
      Object.assign(up, { first: 0, answered: false });
      let redial = () => {};
      const dial = new Promise<void>((resolve) => {
        redial = resolve;
      });
      if (lost === 'before the call') drop(dial);
      const put = client.putBlob(new Uint8Array(2 * MB), 'image/png');
      if (lost !== 'before the call') drop(dial);
      // The digest of 2 MB and the first pages, all with no connection.
      await new Promise((resolve) => setTimeout(resolve, 50));
      redial();
      await put;
      assert.ok(up.first > 0);
      if (leg) assert.ok(up.first <= FIRST_WINDOW, `lost ${lost}: ${up.first} bytes at once onto the new link`);
      else assert.ok(up.first > MB, `lost ${lost}: ${up.first} bytes at once to this computer`);
    }
    drop();
    assert.equal((await read(2 * MB))[0], leg ? 48 * KB : MB);
    client.close();
  }
});
