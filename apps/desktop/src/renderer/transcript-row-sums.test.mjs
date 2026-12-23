import assert from 'node:assert/strict';
import test from 'node:test';

const { TranscriptRowSums } = await import('./transcript-row-sums.ts');

function random(seed) {
  let state = seed >>> 0;
  return () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 2 ** 32;
  };
}

test('rows changed, joined and left keep every sum at what the sizes add up to, to the last bit', () => {
  const next = random(7);
  // Sizes as screens of 1, 1.25, 1.5 and 3 device pixels to a CSS pixel give them.
  const size = () => Math.ceil(next() * 900) / [1, 1.25, 1.5, 3][Math.floor(next() * 4)];
  const sums = new TranscriptRowSums();
  const sizes = [];
  for (let step = 0; step < 4_000; step += 1) {
    const act = next();
    if (act < 0.45 || sizes.length === 0) {
      sizes.push(size());
      sums.push(sizes.at(-1));
    } else if (act < 0.95) {
      const at = Math.floor(next() * sizes.length);
      sizes[at] = size();
      sums.set(at, sizes[at]);
    } else {
      sizes.length = Math.floor(next() * (sizes.length + 1));
      sums.truncate(sizes.length);
    }
  }
  const fresh = new TranscriptRowSums();
  for (const each of sizes) fresh.push(each);
  assert.equal(sums.count, sizes.length);
  for (let at = 0; at <= sizes.length; at += 1) {
    assert.equal(sums.before(at), fresh.before(at), `the first ${at} rows`);
    if (at < sizes.length) assert.equal(sums.get(at), sizes[at]);
  }
});

test('sums do not drift: a row that grows and shrinks 100,000 times above 5,000 rows leaves them where they were', () => {
  const sums = new TranscriptRowSums();
  for (let at = 0; at < 5_000; at += 1) sums.push(40.8 + (at % 7) / 3);
  const before = [1, 2_500, 5_000].map((at) => sums.before(at));
  for (let step = 0; step < 100_000; step += 1) sums.set(0, 40.8 + (step % 9) / 7);
  sums.set(0, 40.8);
  assert.deepEqual(
    [1, 2_500, 5_000].map((at) => sums.before(at)),
    before
  );
});
