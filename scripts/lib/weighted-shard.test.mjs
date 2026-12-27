import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { loadShardWeights, weightForFile } from './weighted-shard.mjs';

const ROOT = fileURLToPath(new URL('../../', import.meta.url));
const WEIGHTS_PATH = join(ROOT, 'scripts/ci/desktop-shard-weights.json');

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
