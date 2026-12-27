import assert from 'node:assert/strict';
import test from 'node:test';
import { planShards } from './lib/gate-scheduler.mjs';

const lane = (name, times) => ({ name, files: Object.keys(times), estimateOf: (file) => times[file] });

test('shards cover every lane file once, keep their lane, run a long file alone and balance the rest', () => {
  const fast = Object.fromEntries(Array.from({ length: 200 }, (_, i) => [`f${i}.test.mjs`, 2_000]));
  const slow = { 'big.slow.test.mjs': 110_000, 's1.slow.test.mjs': 30_000, 's2.slow.test.mjs': 20_000 };
  const lanes = [lane('fast', fast), lane('slow', slow), lane('empty', {})];
  // 560 s of work on 2 workers: 35 s shards.
  const shards = planShards(lanes, 2);
  for (const { name, files } of lanes) {
    const covered = shards.filter((shard) => shard.lane === name).flatMap((shard) => shard.files);
    assert.deepEqual(covered.sort(), [...files].sort());
  }
  assert.ok(shards.some((shard) => shard.files.length === 1 && shard.files[0] === 'big.slow.test.mjs'));
  const fastShards = shards.filter((shard) => shard.lane === 'fast');
  assert.equal(fastShards.length, Math.round(400_000 / 35_000));
  const sizes = fastShards.map((shard) => shard.estimate);
  assert.ok(Math.max(...sizes) - Math.min(...sizes) <= 2_000);
  for (const shard of shards)
    assert.equal(
      shard.estimate,
      shard.files.reduce((s, f) => s + { ...fast, ...slow }[f], 0)
    );
});
