import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { durationQueues, planBatches, shouldStartBrowserPool } from './run-node-tests.mjs';

const RUNNER_URL = new URL('./run-node-tests.mjs', import.meta.url).href;
test('files are partitioned into queues balanced by recorded time', () => {
  const durations = { 'a.test.mjs': 10, 'b.test.mjs': 300, 'c.test.mjs': 20, 'd.test.mjs': 290, 'e.test.mjs': 30 };
  assert.deepEqual(durationQueues(Object.keys(durations), durations, 2), [
    ['b.test.mjs', 'c.test.mjs', 'a.test.mjs'],
    ['d.test.mjs', 'e.test.mjs'],
  ]);
});

test('no queues while no file has a record, with a slot for every file, one slot, or an option among the files', () => {
  const durations = { 'a.test.mjs': 1, 'b.test.mjs': 2, 'c.test.mjs': 3 };
  const files = Object.keys(durations);
  assert.equal(durationQueues(['x.test.mjs', 'y.test.mjs', 'z.test.mjs'], durations, 2), null);
  assert.equal(durationQueues(files, durations, 3), null);
  assert.equal(durationQueues(files, durations, 1), null);
  assert.equal(durationQueues([...files, '--test-only'], durations, 2), null);
});

test('a file without a valid record weighs the median of the recorded files', () => {
  const durations = { 'a.test.mjs': 300, 'b.test.mjs': 100, 'c.test.mjs': 10 };
  assert.deepEqual(durationQueues([...Object.keys(durations), 'new.test.mjs'], durations, 2), [
    ['a.test.mjs'],
    ['b.test.mjs', 'new.test.mjs', 'c.test.mjs'],
  ]);
});

test('zero-ms durations never produce an empty queue and invalid durations are treated as missing', () => {
  for (const [durations, slots] of [
    [{ 'a.test.mjs': 1, 'b.test.mjs': 0, 'c.test.mjs': 0 }, 2],
    [{ 'a.test.mjs': 0, 'b.test.mjs': 0, 'c.test.mjs': 0 }, 2],
    [{ 'a.test.mjs': 10, 'b.test.mjs': 0, 'c.test.mjs': 0, 'd.test.mjs': 0 }, 3],
  ]) {
    const files = Object.keys(durations);
    const queues = durationQueues(files, durations, slots);
    assert.ok(Array.isArray(queues) && queues.length === slots);
    for (const queue of queues) assert.ok(queue.length > 0, `empty queue for ${JSON.stringify(durations)}`);
    assert.deepEqual(queues.flat().sort(), [...files].sort());
  }

  const files = ['a.test.mjs', 'b.test.mjs', 'c.test.mjs'];
  for (const invalid of [-1, Number.NaN, Number.POSITIVE_INFINITY, '10', null]) {
    const queues = durationQueues(files, { 'a.test.mjs': invalid, 'b.test.mjs': 10, 'c.test.mjs': 20 }, 2);
    assert.deepEqual(queues.flat().sort(), files);
  }
  for (const bad of [{ 'a.test.mjs': -1, 'b.test.mjs': Number.NaN, 'c.test.mjs': '1' }, null, [10, 20, 30]]) {
    assert.equal(durationQueues(files, bad, 2), null);
  }
});

test('unweighted --test-shard keeps a single batch so warm and cold shards stay complementary', () => {
  const durations = { 'a.test.mjs': 10, 'b.test.mjs': 300, 'c.test.mjs': 20, 'd.test.mjs': 290, 'e.test.mjs': 30 };
  const files = Object.keys(durations);
  const unsharded = planBatches(['--test', '--test-concurrency=2'], files, { durations }, 'full.log');
  assert.equal(unsharded.batches.length, 2);

  for (const shardArgs of [
    ['--test', '--test-concurrency=2', '--test-shard=1/2'],
    ['--test', '--test-concurrency=2', '--test-shard', '1/2'],
  ]) {
    const sharded = planBatches(shardArgs, files, { durations }, 'full.log');
    assert.deepEqual(sharded.batches, [files]);
    assert.equal(sharded.overlapped, false);
  }
});

test('a single-file run does not start the browser pool', () => {
  assert.equal(shouldStartBrowserPool(['src/foo.slow.test.mjs']), false);
  assert.equal(shouldStartBrowserPool(['--test-name-pattern=bar', 'src/foo.slow.test.mjs']), false);
  assert.equal(shouldStartBrowserPool(['--test-name-pattern', 'bar', 'src/foo.slow.test.mjs']), false);
  assert.equal(
    shouldStartBrowserPool(['--import', './setup.mjs', '--test-timeout', '5000', 'src/foo.slow.test.mjs']),
    false
  );
  assert.equal(shouldStartBrowserPool(['--', 'src/foo.slow.test.mjs']), false);
  assert.equal(shouldStartBrowserPool(['src/a.slow.test.mjs', 'src/b.slow.test.mjs']), true);
  assert.equal(shouldStartBrowserPool(['--test-name-pattern', 'bar', 'src/a.slow.test.mjs', 'src/b.slow.test.mjs']), true);
  assert.equal(shouldStartBrowserPool(['--test-name-pattern', 'bar']), true);
  assert.equal(shouldStartBrowserPool([]), true);
});

async function runRunnerChild(script, { cwd, tempDir }) {
  const env = { ...process.env, TEMP: tempDir, TMP: tempDir, TMPDIR: tempDir };
  delete env.NODE_TEST_CONTEXT;
  const child = spawn(process.execPath, ['--input-type=module', '-e', script], {
    cwd,
    env,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stdout = '';
  let stderr = '';
  child.stdout.on('data', (chunk) => {
    stdout += chunk.toString();
  });
  child.stderr.on('data', (chunk) => {
    stderr += chunk.toString();
  });
  const code = await new Promise((resolve) => child.once('close', (status, signal) => resolve(status ?? signal)));
  return { code, stdout, stderr };
}

test('signal arriving before the first batch spawns nothing and exits with the signal code', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-cancel-before-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const marker = join(dir, 'ran.log');
  const fileA = join(dir, 'a.test.mjs');
  const fileB = join(dir, 'b.test.mjs');
  const body = `import { appendFileSync } from 'node:fs';\nimport test from 'node:test';\ntest('ran', () => { appendFileSync(${JSON.stringify(marker)}, 'ran\\n'); });\n`;
  await writeFile(fileA, body);
  await writeFile(fileB, body);

  for (const files of [[fileA], [fileA, fileB]]) {
    const tempDir = await mkdtemp(join(dir, 'tmp-'));
    const script = `
      import { runNodeTests } from ${JSON.stringify(RUNNER_URL)};
      process.on('newListener', (event) => {
        if (event === 'SIGINT') queueMicrotask(() => process.emit('SIGINT', 'SIGINT'));
      });
      await runNodeTests(['--test'], ${JSON.stringify(files)}, { orderByDuration: true });
    `;
    const result = await runRunnerChild(script, { cwd: dir, tempDir });
    assert.equal(result.code, 130, `expected exit 130 for ${files.length} file(s): ${result.stderr}`);
    assert.equal(existsSync(marker), false, `no batch may run after pre-batch SIGINT (${files.length} file(s))`);
  }
});

test('signal arriving during a rerun stops further rerun attempts and exits with the signal code', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-cancel-rerun-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const tempDir = await mkdtemp(join(dir, 'tmp-'));
  const runsLog = join(dir, 'runs.log');
  const failingFile = join(dir, 'failing.test.mjs');
  await writeFile(
    failingFile,
    `import assert from 'node:assert/strict';
import { appendFileSync } from 'node:fs';
import test from 'node:test';

appendFileSync(${JSON.stringify(runsLog)}, process.env.MIXDOG_TEST_FAILURE_RECORDS + '\\n');

test('always fails', () => {
  assert.fail('intentional failure');
});
`
  );

  // Observe the batch before the runner's exit handler: the reporter has flushed, but the rerun has not settled.
  const script = `
    import assert from 'node:assert/strict';
    import { subscribe } from 'node:diagnostics_channel';
    import { readFileSync } from 'node:fs';
    import { runNodeTests } from ${JSON.stringify(RUNNER_URL)};

    subscribe('child_process', ({ process: child }) => {
      child.once('exit', () => {
        if (!child.spawnargs.includes('--test')) return;
        const records = readFileSync(${JSON.stringify(runsLog)}, 'utf8').trim().split('\\n');
        if (records.length !== 2) return;
        assert.equal(JSON.parse(readFileSync(records[1], 'utf8')).name, 'always fails');
        process.emit('SIGINT', 'SIGINT');
      });
    });
    await runNodeTests(['--test'], [${JSON.stringify(failingFile)}], { rerunFailed: 2 });
  `;

  const result = await runRunnerChild(script, { cwd: dir, tempDir });
  assert.equal(result.code, 130, `expected exit 130 on rerun SIGINT: ${result.stderr}`);
  const runs = (await readFile(runsLog, 'utf8')).trim().split('\n');
  assert.equal(runs.length, 2, `expected initial run + rerun 1 only, got ${runs.length} runs`);
});