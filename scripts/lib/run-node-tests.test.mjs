import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { durationOrder, planBatches, planPlaces, shouldStartBrowserPool } from './run-node-tests.mjs';

const RUNNER_URL = new URL('./run-node-tests.mjs', import.meta.url).href;
test('files are ordered heaviest-first by recorded time', () => {
  const durations = { 'a.test.mjs': 10, 'b.test.mjs': 300, 'c.test.mjs': 20, 'd.test.mjs': 290, 'e.test.mjs': 30 };
  assert.deepEqual(durationOrder(Object.keys(durations), durations, 2), [
    'b.test.mjs',
    'd.test.mjs',
    'e.test.mjs',
    'c.test.mjs',
    'a.test.mjs',
  ]);
});

test('no order while no file has a record, with a slot for every file, one slot, or an option among the files', () => {
  const durations = { 'a.test.mjs': 1, 'b.test.mjs': 2, 'c.test.mjs': 3 };
  const files = Object.keys(durations);
  assert.equal(durationOrder(['x.test.mjs', 'y.test.mjs', 'z.test.mjs'], durations, 2), null);
  assert.equal(durationOrder(files, durations, 3), null);
  assert.equal(durationOrder(files, durations, 1), null);
  assert.equal(durationOrder([...files, '--test-only'], durations, 2), null);
});

test('a file without a valid record weighs the median of the recorded files', () => {
  const durations = { 'a.test.mjs': 300, 'b.test.mjs': 100, 'c.test.mjs': 10 };
  assert.deepEqual(durationOrder([...Object.keys(durations), 'new.test.mjs'], durations, 2), [
    'a.test.mjs',
    'b.test.mjs',
    'new.test.mjs',
    'c.test.mjs',
  ]);
});

test('invalid durations are treated as missing and every file is kept', () => {
  const files = ['a.test.mjs', 'b.test.mjs', 'c.test.mjs'];
  for (const invalid of [-1, Number.NaN, Number.POSITIVE_INFINITY, '10', null]) {
    const order = durationOrder(files, { 'a.test.mjs': invalid, 'b.test.mjs': 10, 'c.test.mjs': 20 }, 2);
    assert.deepEqual([...order].sort(), files);
  }
  for (const bad of [{ 'a.test.mjs': -1, 'b.test.mjs': Number.NaN, 'c.test.mjs': '1' }, null, [10, 20, 30]]) {
    assert.equal(durationOrder(files, bad, 2), null);
  }
});

test('a slot takes the next file as soon as its last one ends, and no more files run at once than --test-concurrency', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-dynamic-queue-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const events = join(dir, 'events.log');
  const names = ['a.test.mjs', 'b.test.mjs', 'c.test.mjs', 'd.test.mjs'];
  // a, the longest file, ends once c and d have started beside it; the limit ends it only when they wait for a.
  const untilOthersStarted = `const limit = Date.now() + 60_000; while (Date.now() < limit && !['c', 'd'].every((name) => readFileSync(${JSON.stringify(events)}, 'utf8').includes('start ' + name))) await sleep(20);`;
  // The records call b the long file: a split made ahead of time would queue c and d behind a.
  const hints = { 'a.test.mjs': 10, 'b.test.mjs': 1000, 'c.test.mjs': 10, 'd.test.mjs': 10 };
  const files = [];
  for (const name of names) {
    const file = join(dir, name);
    files.push(file);
    hints[file] = hints[name];
    await writeFile(
      file,
      `import { appendFileSync, readFileSync } from 'node:fs';\nimport { setTimeout as sleep } from 'node:timers/promises';\nimport test from 'node:test';\n` +
        `test('${name}', async () => { appendFileSync(${JSON.stringify(events)}, 'start ${name}\\n'); ${name === 'a.test.mjs' ? untilOthersStarted : ''} appendFileSync(${JSON.stringify(events)}, 'end ${name}\\n'); });\n`
    );
  }
  const tempDir = await mkdtemp(join(dir, 'tmp-'));
  const script = `
    import { runNodeTests } from ${JSON.stringify(RUNNER_URL)};
    await runNodeTests(['--test', '--test-concurrency=2'], ${JSON.stringify(files)}, { orderByDuration: true, durationHints: ${JSON.stringify(hints)} });
  `;
  const result = await runRunnerChild(script, { cwd: dir, tempDir });
  assert.equal(result.code, 0, result.stderr);
  const lines = (await readFile(events, 'utf8')).trim().split('\n');
  const endA = lines.indexOf('end a.test.mjs');
  for (const name of ['c.test.mjs', 'd.test.mjs']) {
    assert.ok(lines.indexOf(`start ${name}`) < endA, `${name} waited for a: ${lines.join(', ')}`);
  }
  let running = 0;
  let most = 0;
  for (const line of lines) {
    running += line.startsWith('start ') ? 1 : -1;
    most = Math.max(most, running);
  }
  assert.equal(most, 2, `files running at once: ${lines.join(', ')}`);
});

test('unweighted --test-shard keeps a single batch so warm and cold shards stay complementary', () => {
  const durations = { 'a.test.mjs': 10, 'b.test.mjs': 300, 'c.test.mjs': 20, 'd.test.mjs': 290, 'e.test.mjs': 30 };
  const files = Object.keys(durations);
  const unsharded = planBatches(['--test', '--test-concurrency=2'], files, { durations }, 'full.log');
  assert.equal(unsharded.batches.length, files.length);
  assert.equal(unsharded.slots, 2);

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
test('on a shared PC every heavy file is a batch of its own and fast files go in small groups, one file at a time', () => {
  const fast = Array.from({ length: 200 }, (_, index) => `src/${index}.test.mjs`);
  const heavy = ['src/a.slow.test.mjs', 'src/b.slow.test.mjs', 'src/c.slow.test.mjs'];
  const options = {
    limits: { heavy: { least: 1, most: 2 }, fast: { least: 8, most: 8 } },
    durations: { [heavy[0]]: 5, [heavy[1]]: 10, [heavy[2]]: 900 },
  };
  const [groups, single] = planPlaces(['--test'], [...heavy, ...fast], options, 'full.log');
  assert.deepEqual(groups.batches.flat(), fast);
  assert.ok(groups.batches.every((batch) => batch.length <= 16));
  assert.equal(groups.kind, 'fast');
  assert.ok(groups.slots <= 8);
  assert.deepEqual(single.batches, [[heavy[2]], [heavy[1]], [heavy[0]]]);
  assert.equal(single.kind, 'heavy');
  assert.ok(single.slots <= 2);
  assert.ok(single.batchRunArgs().includes('--test-concurrency=1'));

  const [one] = planPlaces(['--test', '--test-concurrency=1'], heavy, options, 'full.log');
  assert.equal(one.slots, 1, 'a run may ask for less than the shared number');
  const unsplit = ['--test-concurrency=9', '-x', ...heavy];
  const [whole] = planPlaces(['--test'], unsplit, { ...options, whole: true }, 'full.log');
  assert.deepEqual(whole.batches, [['-x', ...heavy]]);
  const shard = { ...options, whole: true, argBudget: 1 };
  const [split] = planPlaces(['--test', '--test-shard=1/2'], heavy, shard, 'full.log');
  assert.equal(split.batches.length, heavy.length, 'a shard too long for one command line is split');
});
