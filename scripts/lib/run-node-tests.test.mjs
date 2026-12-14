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

test('no queues while a file has no record, with a slot for every file, one slot, or an option among the files', () => {
  const durations = { 'a.test.mjs': 1, 'b.test.mjs': 2, 'c.test.mjs': 3 };
  const files = Object.keys(durations);
  assert.equal(durationQueues([...files, 'new.test.mjs'], durations, 2), null);
  assert.equal(durationQueues(files, durations, 3), null);
  assert.equal(durationQueues(files, durations, 1), null);
  assert.equal(durationQueues([...files, '--test-only'], durations, 2), null);
});

test('zero-ms durations never produce an empty queue and invalid durations order nothing', () => {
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

  for (const bad of [
    { 'a.test.mjs': -1, 'b.test.mjs': 10, 'c.test.mjs': 20 },
    { 'a.test.mjs': Number.NaN, 'b.test.mjs': 10, 'c.test.mjs': 20 },
    { 'a.test.mjs': Number.POSITIVE_INFINITY, 'b.test.mjs': 10, 'c.test.mjs': 20 },
    { 'a.test.mjs': '10', 'b.test.mjs': 10, 'c.test.mjs': 20 },
    { 'a.test.mjs': null, 'b.test.mjs': 10, 'c.test.mjs': 20 },
    null,
    [10, 20, 30],
  ]) {
    assert.equal(durationQueues(['a.test.mjs', 'b.test.mjs', 'c.test.mjs'], bad, 2), null);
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
  const code = await new Promise((resolve) => child.once('exit', (status, signal) => resolve(status ?? signal)));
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
import { appendFileSync, readFileSync, statSync, watch } from 'node:fs';
import { connect } from 'node:net';
import { basename, dirname } from 'node:path';
import test from 'node:test';

appendFileSync(${JSON.stringify(runsLog)}, 'run\\n');
const runCount = readFileSync(${JSON.stringify(runsLog)}, 'utf8').trim().split('\\n').length;

test('always fails', () => {
  assert.fail('intentional failure');
});

test('signal runner on first rerun after failure is recorded', async () => {
  if (runCount !== 2) return;
  const recordsPath = process.env.MIXDOG_TEST_FAILURE_RECORDS;
  const hasRecord = () => {
    try {
      return statSync(recordsPath).size > 0;
    } catch {
      return false;
    }
  };
  if (!hasRecord()) {
    // On macOS kqueue, watching the parent directory misses in-place appendFileSync writes to an already-created empty file.
    await new Promise((resolve) => {
      let fileWatcher = null;
      const done = () => {
        dirWatcher.close();
        fileWatcher?.close();
        resolve();
      };
      const watchFileIfPresent = () => {
        if (fileWatcher) return;
        try {
          fileWatcher = watch(recordsPath, () => {
            if (hasRecord()) done();
          });
        } catch {
          // Created lazily on first failure write; dirWatcher attaches fileWatcher once it appears.
        }
      };
      const dirWatcher = watch(dirname(recordsPath), (_event, name) => {
        if (name && name !== basename(recordsPath)) return;
        if (hasRecord()) {
          done();
          return;
        }
        watchFileIfPresent();
        if (hasRecord()) done();
      });
      watchFileIfPresent();
      if (hasRecord()) done();
    });
  }
  const socket = connect(Number(process.env.MIXDOG_TEST_SIGNAL_PORT), '127.0.0.1');
  await new Promise((resolve) => socket.once('close', resolve));
});
`
  );

  const script = `
    import { createServer } from 'node:net';
    import { once } from 'node:events';
    import { runNodeTests } from ${JSON.stringify(RUNNER_URL)};

    const trigger = createServer((socket) => {
      socket.end();
      trigger.close();
      process.emit('SIGINT', 'SIGINT');
    });
    trigger.listen(0, '127.0.0.1');
    await once(trigger, 'listening');
    process.env.MIXDOG_TEST_SIGNAL_PORT = String(trigger.address().port);
    try {
      await runNodeTests(['--test'], [${JSON.stringify(failingFile)}], { rerunFailed: 2 });
    } finally {
      trigger.close();
    }
  `;

  const result = await runRunnerChild(script, { cwd: dir, tempDir });
  assert.equal(result.code, 130, `expected exit 130 on rerun SIGINT: ${result.stderr}`);
  const runs = (await readFile(runsLog, 'utf8')).trim().split('\n');
  assert.equal(runs.length, 2, `expected initial run + rerun 1 only, got ${runs.length} runs`);
});