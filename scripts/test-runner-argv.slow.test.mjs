// The suite is discovered, not listed: a full run hands Node ~700 paths, which
// overflows the OS command line. These cases pin the batching that keeps a
// full run alive and the flag errors that must stay flag errors.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, readdir, rename, rm, utimes, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { ownedProcesses, RUNNER_TEMP_PREFIXES } from './lib/run-node-tests.mjs';
import { waitForFile } from './lib/wait-for-file.mjs';

const runNodeTestsUrl = new URL('./lib/run-node-tests.mjs', import.meta.url).href;
const waitForFileUrl = new URL('./lib/wait-for-file.mjs', import.meta.url).href;

async function fixture(t, entries) {
  const cwd = await mkdtemp(join(tmpdir(), 'mixdog-test-runner-argv-'));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  for (const [relative, content] of Object.entries(entries)) {
    const path = join(cwd, relative);
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, content);
  }
  return cwd;
}

function runNode(cwd, args, timeout = 60_000) {
  const env = { ...process.env };
  delete env.NODE_TEST_CONTEXT;
  const result = spawnSync(process.execPath, args, { cwd, env, encoding: 'utf8', timeout });
  assert.ifError(result.error);
  assert.equal(result.signal, null);
  return result;
}

test('a batched run executes every file, keeps one full log, and fails on any failing batch', async (t) => {
  const cwd = await fixture(t, {
    'first.test.mjs': "import test from 'node:test';\ntest('first batch case', () => {});\n",
    'second.test.mjs':
      "import test from 'node:test';\ntest('second batch case', () => { throw new Error('second batch failure'); });\n",
    'third.test.mjs': "import test from 'node:test';\ntest('third batch case', () => {});\n",
  });
  const probe = `
    const { runNodeTests } = await import(${JSON.stringify(runNodeTestsUrl)});
    await runNodeTests(['--test'], JSON.parse(process.argv[1]), { argBudget: 1 });
  `;
  const files = ['first.test.mjs', 'second.test.mjs', 'third.test.mjs'];
  const result = runNode(cwd, ['--input-type=module', '--eval', probe, JSON.stringify(files)]);
  assert.equal(result.status, 1, result.stderr);
  assert.equal(result.stderr.match(/^Full test log: /gm).length, 1);
  assert.equal(result.stdout.match(/^. duration_ms /gm).length, files.length, 'one batch per file');
  assert.match(result.stdout, /second batch failure/);
  const logPath = /^Full test log: (.+)$/m.exec(result.stderr)[1];
  t.after(() => rm(dirname(logPath), { recursive: true, force: true }));
  assert.deepEqual(await readdir(dirname(logPath)), ['full.log'], 'per-batch logs are merged away');
  const log = await readFile(logPath, 'utf8');
  for (const name of ['first batch case', 'second batch case', 'third batch case']) assert.match(log, new RegExp(name));
});

test('a process a test leaves running is killed, while one that only names the scratch root survives', async (t) => {
  const cwd = await fixture(t, {
    'leak.test.mjs': `
      import { spawn } from 'node:child_process';
      import { mkdirSync, renameSync, writeFileSync } from 'node:fs';
      import { join } from 'node:path';
      import test from 'node:test';
      import { waitForFile } from ${JSON.stringify(waitForFileUrl)};
      test('starts a server and forgets it', async () => {
        const data = process.env.MIXDOG_DATA_DIR;
        const nested = join(data, 'a', 'b', 'c');
        mkdirSync(nested, { recursive: true });
        const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)', data], {
          cwd: nested,
          detached: true,
          stdio: 'ignore',
        });
        child.unref();
        writeFileSync('leak.tmp', JSON.stringify({ pid: child.pid, scratch: process.env.TEMP }));
        renameSync('leak.tmp', 'leak.json');
        await waitForFile('bystander.ready');
      });
    `,
  });
  const alive = (pid) => {
    try {
      process.kill(pid, 0);
      return true;
    } catch {
      return false;
    }
  };
  const probe = `
    const { runNodeTests } = await import(${JSON.stringify(runNodeTestsUrl)});
    await runNodeTests(['--test'], ['leak.test.mjs']);
  `;
  const env = { ...process.env };
  delete env.NODE_TEST_CONTEXT;
  const run = spawn(process.execPath, ['--input-type=module', '--eval', probe], { cwd, env });
  const output = { stdout: '', stderr: '' };
  run.stdout.on('data', (chunk) => (output.stdout += chunk));
  run.stderr.on('data', (chunk) => (output.stderr += chunk));
  const status = new Promise((resolve) => run.on('close', resolve));
  const leakPath = join(cwd, 'leak.json');
  await waitForFile(leakPath);
  const { pid, scratch } = JSON.parse(await readFile(leakPath, 'utf8'));
  t.after(() => alive(pid) && process.kill(pid));
  const bystander = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)', scratch], { stdio: 'ignore' });
  t.after(() => bystander.kill());
  await new Promise((resolve) => bystander.on('spawn', resolve));
  await writeFile(join(cwd, 'bystander.ready'), '');
  const code = await status;
  t.after(() => rm(dirname(/^Full test log: (.+)$/m.exec(output.stderr)[1]), { recursive: true, force: true }));
  assert.equal(code, 0, output.stdout + output.stderr);
  assert.match(output.stderr, new RegExp(`Killing \\d+ process\\(es\\) a test left running: (?:\\d+ )*${pid}\\b`));
  assert.doesNotMatch(output.stderr, new RegExp(`left running:.*\\b${bystander.pid}\\b`));
  assert.equal(alive(pid), false, 'the leaked process was killed');
  assert.equal(alive(bystander.pid), true, 'the process outside the run survived');
  assert.match(output.stdout.trimEnd().split('\n').at(-1), /^\[failure-summary\] 0 failed, 0 flaky/);
});

test('a process outside the run that took the pid of a spawn the run saw exit survives the run', async (t) => {
  // Windows hands a freed pid to the next process within milliseconds. The
  // ledger here records what a test sees when a child it started exits a
  // moment before a process outside the run (another run's test runner, in
  // the gate) starts under the same pid.
  const cwd = await fixture(t, {
    'reuse.test.mjs': `
      import { appendFileSync, existsSync, readFileSync, writeFileSync } from 'node:fs';
      import test from 'node:test';
      import { waitForFile } from ${JSON.stringify(waitForFileUrl)};
      test('a recorded child exits and its pid is reused', async () => {
        writeFileSync('started', '');
        await waitForFile('bystander.json');
        const { pid, before } = JSON.parse(readFileSync('bystander.json', 'utf8'));
        const spawned = \`\${pid} \${before - 1_005} \${before - 1_000}\`;
        appendFileSync(\`\${process.env.MIXDOG_TEST_FAILURE_RECORDS}.spawns\`, \`\${spawned}\\n\${spawned} \${before - 700}\\n\`);
      });
    `,
  });
  const probe = `
    const { runNodeTests } = await import(${JSON.stringify(runNodeTestsUrl)});
    await runNodeTests(['--test'], ['reuse.test.mjs']);
  `;
  const env = { ...process.env };
  delete env.NODE_TEST_CONTEXT;
  const run = spawn(process.execPath, ['--input-type=module', '--eval', probe], { cwd, env });
  const output = { stdout: '', stderr: '' };
  run.stdout.on('data', (chunk) => (output.stdout += chunk));
  run.stderr.on('data', (chunk) => (output.stderr += chunk));
  const status = new Promise((resolve) => run.on('close', resolve));
  await waitForFile(join(cwd, 'started'));
  const before = Date.now();
  const bystander = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore' });
  t.after(() => bystander.kill());
  await new Promise((resolve) => bystander.on('spawn', resolve));
  await writeFile(join(cwd, 'bystander.tmp'), JSON.stringify({ pid: bystander.pid, before }));
  await rename(join(cwd, 'bystander.tmp'), join(cwd, 'bystander.json'));
  const code = await status;
  t.after(() => rm(dirname(/^Full test log: (.+)$/m.exec(output.stderr)[1]), { recursive: true, force: true }));
  assert.equal(code, 0, output.stdout + output.stderr);
  assert.doesNotMatch(output.stderr, new RegExp(`left running:.*\\b${bystander.pid}\\b`));
  assert.doesNotThrow(() => process.kill(bystander.pid, 0), 'the process outside the run survived');
});

test('ownership follows recorded spawns and their descendants, never a reused pid', () => {
  const scratchDir = join(tmpdir(), 'mixdog-test-scratch-x');
  const at = (offset) => 1_000_000 + offset;
  // A recorded spawn: the clock before and after the spawn call, and its exit when seen.
  const spawned = (pid, before, since, exited) => ({
    pid,
    before: at(before),
    since: at(since),
    ...(exited === undefined ? {} : { exited: at(exited) }),
  });
  const snapshot = [
    // Orphan of recorded spawn 10 (exited), started while the spawn call was
    // still returning, and its child.
    { pid: 11, ppid: 10, created: at(4_800), exe: 'C:\\Windows\\System32\\cmd.exe' },
    { pid: 12, ppid: 11, created: at(5_100), exe: 'C:\\pg\\postgres.exe' },
    // Recorded spawn 20 is alive under its own identity.
    { pid: 20, ppid: 1, created: at(5_996), exe: 'node.exe' },
    // Pid 30 was recorded, exited and was reused by a later, unrelated process:
    // its younger child is not the run's, an older orphan of the recorded one is.
    { pid: 30, ppid: 1, created: at(60_000), exe: 'editor.exe' },
    { pid: 31, ppid: 30, created: at(61_000), exe: 'editor-helper.exe' },
    { pid: 32, ppid: 30, created: at(8_000), exe: 'node.exe' },
    // Executes from the scratch root, parent unknown.
    { pid: 40, ppid: 2, created: at(9_000), exe: join(scratchDir, 'data', 'pg', 'bin', 'postgres.exe') },
    // Only names the scratch root; not started by the run.
    { pid: 50, ppid: 3, created: at(9_500), exe: 'code.exe' },
    // Another run's node --test process took recorded spawn 60's pid 1.5 s
    // after that spawn had exited; neither it nor its test file process is
    // this run's.
    { pid: 60, ppid: 4, created: at(11_500), exe: 'node.exe' },
    { pid: 61, ppid: 60, created: at(30_000), exe: 'node.exe' },
    // Recorded spawn 70's exit was never seen (its spawner ended first); the
    // process holding its pid was created a second after that spawn.
    { pid: 70, ppid: 5, created: at(13_000), exe: 'node.exe' },
    // A process that reused exited spawn 80's pid and is gone left this child.
    { pid: 81, ppid: 80, created: at(16_000), exe: 'node.exe' },
  ];
  const anchors = [
    spawned(10, 4_700, 5_000, 5_200),
    spawned(20, 5_990, 6_000),
    spawned(30, 6_990, 7_000, 9_000),
    spawned(60, 9_990, 10_000, 10_300),
    spawned(70, 11_990, 12_000),
    spawned(80, 13_990, 14_000, 15_000),
  ];
  const owned = ownedProcesses(snapshot, anchors, { scratchDir, platform: 'win32' });
  assert.deepEqual(
    owned.map((entry) => entry.pid).sort((a, b) => a - b),
    [11, 12, 20, 32, 40]
  );
});

test('a batch that never finishes is killed by the watchdog and named, and later batches still run', async (t) => {
  const cwd = await fixture(t, {
    'hang.test.mjs':
      "import test from 'node:test';\ntest('never settles', () => new Promise(() => setInterval(() => {}, 1000)));\n",
    'after.test.mjs': "import test from 'node:test';\ntest('later batch case', () => {});\n",
  });
  // Only the batch that never finishes meets its limit: the other one ends on its own, however slowly it starts.
  const probe = `
    process.env.MIXDOG_TEST_BATCH_TIMEOUT_MS = '2000';
    const { runNodeTests } = await import(${JSON.stringify(runNodeTestsUrl)});
    const arm = globalThis.setTimeout;
    let limits = 0;
    globalThis.setTimeout = (run, ms, ...rest) => arm(run, ms === 2000 && ++limits > 1 ? 2 ** 31 - 1 : ms, ...rest);
    await runNodeTests(['--test'], ['hang.test.mjs', 'after.test.mjs'], { argBudget: 1 });
  `;
  const result = runNode(cwd, ['--input-type=module', '--eval', probe], 60_000);
  t.after(() => rm(dirname(/^Full test log: (.+)$/m.exec(result.stderr)[1]), { recursive: true, force: true }));
  assert.equal(result.status, 1, result.stdout + result.stderr);
  assert.match(result.stderr, /Test batch hung after 0\.03 min: hang\.test\.mjs; killing its process tree/);
  assert.match(result.stdout, /^\s+\d+ms {2}after\.test\.mjs$/m, 'the next batch ran');
  assert.deepEqual(result.stdout.trimEnd().split('\n').slice(-3), [
    '[failure-summary] 0 failed, 0 flaky, 1 hung batch(es) (every failed test is named below)',
    '[failure-summary] HUNG hung after 0.03 min: hang.test.mjs',
    '[failure-summary] policy: --rerun-failed is off, so every failure fails the run (pass --rerun-failed <n> to classify flaky)',
  ]);
});

const GREEN = "import test from 'node:test';\ntest('green case', () => {});\n";

test('the start-of-run prune removes old leftovers of every runner prefix and spares fresh and unrelated dirs', async (t) => {
  const cwd = await fixture(t, { 'green.test.mjs': GREEN });
  const tempRoot = await mkdtemp(join(tmpdir(), 'mixdog-test-runner-temp-'));
  t.after(() => rm(tempRoot, { recursive: true, force: true }));
  const old = new Date(Date.now() - 4 * 24 * 60 * 60 * 1000);
  const keep = [];
  for (const prefix of RUNNER_TEMP_PREFIXES) {
    for (const [name, mtime] of [
      [`${prefix}old`, old],
      [`${prefix}fresh`, new Date()],
    ]) {
      const dir = join(tempRoot, name);
      await mkdir(dir);
      await writeFile(join(dir, 'file'), 'x');
      await utimes(dir, mtime, mtime);
      if (mtime !== old) keep.push(name);
    }
  }
  await mkdir(join(tempRoot, 'unrelated-old'));
  await utimes(join(tempRoot, 'unrelated-old'), old, old);
  keep.push('unrelated-old');
  assert.equal(RUNNER_TEMP_PREFIXES.length, 3);
  const probe = `
    const { runNodeTests } = await import(${JSON.stringify(runNodeTestsUrl)});
    await runNodeTests(['--test'], ['green.test.mjs']);
  `;
  const env = { ...process.env, TEMP: tempRoot, TMP: tempRoot, TMPDIR: tempRoot };
  delete env.NODE_TEST_CONTEXT;
  const result = spawnSync(process.execPath, ['--input-type=module', '--eval', probe], {
    cwd,
    env,
    encoding: 'utf8',
    timeout: 60_000,
    windowsHide: true,
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.deepEqual((await readdir(tempRoot)).sort(), keep.sort());
});
