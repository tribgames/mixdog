// Bulk pages paced to their link: the link stays full, and a message sent after them waits behind about a quarter second of bytes.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { LinkWindow } from '../src/link-window.ts';

const KB = 1024;
const MB = 1024 * KB;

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
