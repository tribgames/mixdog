import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { loadShardWeights, weightForFile } from './weighted-shard.mjs';

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const WEIGHTS_PATH = join(ROOT, 'scripts/ci/desktop-shard-weights.json');

test('shard 1 names the files without a weight, the other shards stay silent', () => {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-weights-'));
  try {
    for (const name of ['a', 'b', 'c']) writeFileSync(join(dir, `${name}.test.mjs`), '');
    writeFileSync(join(dir, 'weights.json'), '{"lanes":{"fast":{"weights":{"a.test.mjs":9,"b.test.mjs":0}}}}');
    const run = (shard) =>
      spawnSync(
        process.execPath,
        [join(ROOT, 'scripts/test.mjs'), '--list', '--shard-weights', 'weights.json', `--test-shard=${shard}/2`],
        { cwd: dir, encoding: 'utf8' }
      );
    const first = run(1);
    assert.equal(first.status, 0, first.stderr);
    assert.match(first.stderr, /^::warning::2 of 3 fast test files have no weight in .*: b\.test\.mjs c\.test\.mjs$/m);
    assert.doesNotMatch(first.stdout, /::warning::/);
    assert.doesNotMatch(run(2).stderr, /::warning::/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('desktop-shard-weights.json covers desktop slow and fast lanes as complete disjoint partitions', () => {
  const desktopDir = join(ROOT, 'apps/desktop');
  const listDesktop = (extraArgs) =>
    execFileSync(process.execPath, [join(ROOT, 'scripts/test.mjs'), '--list', ...extraArgs], {
      cwd: desktopDir,
      encoding: 'utf8',
    })
      .split(/\r?\n/)
      .map((line) => line.trim().split(/\s+/)[1])
      .filter(Boolean);

  for (const [lane, excludePath, count] of [
    ['slow', 'src/main/web-push-electron-runtime.slow.test.mjs', 6],
    ['fast', 'src/main/protocol/event-loop-lag.test.mjs', 4],
  ]) {
    const all = listDesktop(['--lane', lane, '--exclude-path', excludePath]).sort();
    const shards = Array.from({ length: count }, (_, index) =>
      listDesktop([
        '--lane',
        lane,
        '--exclude-path',
        excludePath,
        `--test-shard=${index + 1}/${count}`,
        '--shard-weights',
        WEIGHTS_PATH,
      ])
    );
    const combined = shards.flat();
    assert.equal(combined.length, all.length, `${lane}: combined shard count equals unsharded count`);
    assert.deepEqual([...combined].sort(), all, `${lane}: disjoint union of shards 1..${count} equals full lane`);
    const cfg = loadShardWeights(WEIGHTS_PATH, lane);
    if (lane === 'slow') {
      // Only shard 1 installs Electron.
      for (const pinned of ['scripts/electron-fuses.slow.test.mjs', 'src/main/sharp-electron-linux.slow.test.mjs']) {
        assert.ok(shards[0].includes(pinned), `slow shard 1 includes ${pinned}`);
        assert.ok(
          shards.slice(1).every((shard) => !shard.includes(pinned)),
          `only slow shard 1 runs ${pinned}`
        );
      }
    }
    const loads = shards.map((bucket) => bucket.reduce((sum, file) => sum + weightForFile(file, cfg), 0));
    const ratio = Math.max(...loads) / Math.min(...loads);
    assert.ok(ratio < 1.15, `${lane} shard predicted loads should be within 15% (got ${JSON.stringify(loads)})`);
  }
});
