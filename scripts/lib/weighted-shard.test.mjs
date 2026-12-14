import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  extractShardOption,
  loadShardWeights,
  parseShardSpec,
  partitionWeighted,
  selectWeightedShard,
  weightForFile,
} from './weighted-shard.mjs';

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const WEIGHTS_PATH = join(ROOT, 'scripts/ci/desktop-shard-weights.json');

test('parseShardSpec and extractShardOption validate shard specs and strip --test-shard', () => {
  assert.deepEqual(parseShardSpec('2/3'), { index: 2, count: 3 });
  assert.throws(() => parseShardSpec('0/3'), /between 1 and count/);
  assert.throws(() => parseShardSpec('4/3'), /between 1 and count/);
  assert.throws(() => parseShardSpec('abc'), /<index>\/<count>/);

  assert.deepEqual(extractShardOption(['--expose-gc', '--test-shard=2/3', '--test-concurrency=2']), {
    shard: { index: 2, count: 3 },
    rest: ['--expose-gc', '--test-concurrency=2'],
  });
  assert.deepEqual(extractShardOption(['--test-shard', '1/3', '--expose-gc']), {
    shard: { index: 1, count: 3 },
    rest: ['--expose-gc'],
  });
  assert.deepEqual(extractShardOption(['--expose-gc']), {
    shard: null,
    rest: ['--expose-gc'],
  });
});

test('partitionWeighted balances heavy files by LPT, respects pins, handles unknown files, and orders heaviest-first', () => {
  const files = ['a.test.mjs', 'b.test.mjs', 'c.test.mjs', 'd.test.mjs', 'e.test.mjs', 'f.test.mjs', 'pinned.test.mjs'];
  const weights = {
    'a.test.mjs': 170,
    'b.test.mjs': 160,
    'c.test.mjs': 130,
    'd.test.mjs': 120,
    'e.test.mjs': 110,
    'f.test.mjs': 100,
    'pinned.test.mjs': 5,
  };
  const buckets = partitionWeighted(files, {
    count: 3,
    weights,
    defaultMs: 10,
    pins: { 'pinned.test.mjs': 1 },
  });

  // Complete disjoint partition of every input file.
  const flat = buckets.flat().sort();
  assert.deepEqual(flat, [...files].sort());
  assert.ok(buckets[0].includes('pinned.test.mjs'), 'pinned file stays in shard 1');

  // Exact LPT loads: shard 1 = 5+130+120 (255), shard 2 = 170+100 (270), shard 3 = 160+110 (270).
  const loads = buckets.map((bucket) => bucket.reduce((sum, file) => sum + weights[file], 0));
  assert.deepEqual(loads, [255, 270, 270]);

  // Heaviest file starts first within each bucket.
  for (const bucket of buckets) {
    for (let i = 1; i < bucket.length; i += 1) {
      assert.ok(weights[bucket[i - 1]] >= weights[bucket[i]], `bucket ${JSON.stringify(bucket)} not descending`);
    }
  }

  // Unknown files fall back to longest matching directory default, then lane default.
  assert.equal(
    weightForFile('src/renderer/new-file.test.mjs', {
      weights: {},
      dirDefaults: { 'src/': 200, 'src/renderer/': 800 },
      defaultMs: 500,
    }),
    800
  );
  assert.equal(
    selectWeightedShard(files, { index: 2, count: 3, weights, defaultMs: 10, pins: { 'pinned.test.mjs': 1 } }).length,
    buckets[1].length
  );
});

test('desktop-shard-weights.json covers desktop slow (6-way) and fast (3-way) lanes as complete disjoint partitions', () => {
  const desktopDir = join(ROOT, 'apps/desktop');
  const listDesktop = (extraArgs) =>
    execFileSync(process.execPath, [join(ROOT, 'scripts/test.mjs'), '--list', ...extraArgs], {
      cwd: desktopDir,
      encoding: 'utf8',
    })
      .split(/\r?\n/)
      .map((line) => line.trim().split(/\s+/)[1])
      .filter(Boolean);

  for (const [lane, excludePath, shardCount] of [
    ['slow', 'src/main/web-push-electron-runtime.slow.test.mjs', 6],
    ['fast', 'src/main/protocol/event-loop-lag.test.mjs', 3],
  ]) {
    const all = listDesktop(['--lane', lane, '--exclude-path', excludePath]).sort();
    const shards = Array.from({ length: shardCount }, (_, idx) =>
      listDesktop([
        '--lane',
        lane,
        '--exclude-path',
        excludePath,
        `--test-shard=${idx + 1}/${shardCount}`,
        '--shard-weights',
        WEIGHTS_PATH,
      ])
    );
    const combined = shards.flat();
    assert.equal(combined.length, all.length, `${lane}: combined shard count equals unsharded count`);
    assert.deepEqual([...combined].sort(), all, `${lane}: disjoint union of shards 1..${shardCount} equals full lane`);
    const cfg = loadShardWeights(WEIGHTS_PATH, lane);
    if (lane === 'slow') {
      // Every Linux Electron slow test is pinned to shard 1 so shards 2..6 need no Electron binary.
      for (const pinned of ['scripts/electron-fuses.slow.test.mjs', 'src/main/sharp-electron-linux.slow.test.mjs']) {
        assert.ok(shards[0].includes(pinned), `slow shard 1 includes ${pinned}`);
        for (let i = 1; i < shardCount; i += 1) {
          assert.ok(!shards[i].includes(pinned), `slow shard ${i + 1} excludes ${pinned}`);
        }
      }
      const loads = shards.map((bucket) => bucket.reduce((sum, file) => sum + weightForFile(file, cfg), 0));
      const ratio = Math.max(...loads) / Math.min(...loads);
      assert.ok(ratio < 1.15, `slow shard predicted loads should be within 15% (got ${JSON.stringify(loads)})`);
    }
  }
});
