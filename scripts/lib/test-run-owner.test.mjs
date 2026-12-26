import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { openSync } from 'node:fs';
import { mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { IN_PLACE_ENV, openPlaces, PLACES_DIR_ENV } from './test-places.mjs';
import { starters } from './test-run-owner.mjs';
import { waitForFile } from './wait-for-file.mjs';

const RUNNER_URL = new URL('./run-node-tests.mjs', import.meta.url).href;

// A run on a shared PC (one place) of one test file, which records its pid and then lasts until `go` exists.
async function fixture(t, name = 'lasting.slow.test.mjs') {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-run-owner-'));
  t.after(() => rm(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }));
  const file = join(dir, name);
  const started = join(dir, 'started');
  const go = join(dir, 'go');
  await writeFile(
    file,
    `import { existsSync, renameSync, writeFileSync } from 'node:fs';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
test('lasts', async () => {
  writeFileSync(${JSON.stringify(`${started}.tmp`)}, String(process.pid));
  renameSync(${JSON.stringify(`${started}.tmp`)}, ${JSON.stringify(started)});
  while (!existsSync(${JSON.stringify(go)})) await delay(50);
});
`
  );
  const env = {
    ...process.env,
    TEMP: dir,
    TMP: dir,
    TMPDIR: dir,
    [PLACES_DIR_ENV]: join(dir, 'places'),
    MIXDOG_TEST_HEAVY_PLACES: '1',
  };
  for (const name of ['CI', 'NODE_TEST_CONTEXT', IN_PLACE_ENV, 'npm_lifecycle_event']) delete env[name];
  const script = `import { runNodeTests } from ${JSON.stringify(RUNNER_URL)};
await runNodeTests(['--test'], [${JSON.stringify(file)}]);`;
  return { dir, env, started, go, args: ['--input-type=module', '-e', script] };
}

async function ended(pid) {
  for (;;) {
    try {
      process.kill(pid, 0);
    } catch {
      return;
    }
    await delay(50);
  }
}

const startedPid = async (path) => {
  await waitForFile(path, 60_000);
  return Number(await readFile(path, 'utf8'));
};

// Starts the runner from a process of its own, which stays. Windows would otherwise end a child of Node with its parent.
const startThrough = (args, options, then = 'setInterval(() => {}, 1000)') =>
  spawn(
    process.execPath,
    [
      '-e',
      `const child = require('node:child_process').spawn(process.execPath, ${JSON.stringify(args)}, { stdio: 'inherit', detached: true, windowsHide: true });
       ${then};`,
    ],
    options
  );

test('the program that started npm is found behind the processes npm adds, and never a pid taken over since', () => {
  const at = (pid, ppid, created, exe) => ({ pid, ppid, created, exe });
  const shell = at(10, 1, 100, 'C:\\pwsh.exe');
  const npm = [
    at(20, 10, 200, 'C:\\node.exe'),
    at(30, 20, 300, 'C:\\Windows\\cmd.exe'),
    at(40, 30, 400, 'C:\\node.exe'),
  ];
  assert.deepEqual(starters([shell, ...npm], 40), [30, 20, 10]);
  assert.deepEqual(starters([at(10, 1, 900, 'C:\\other.exe'), ...npm], 40), [30, 20]);
  assert.deepEqual(starters([shell, at(40, 10, 400, 'C:\\node.exe')], 40), [10]);
});

test('a run waits for the place another run holds before its file starts', async (t) => {
  const { dir, env, started, go, args } = await fixture(t);
  const places = await openPlaces({ dir: env[PLACES_DIR_ENV], limits: { heavy: { least: 1, most: 1 } } });
  t.after(() => places.close());
  const giveBack = await places.take('heavy');
  const run = spawn(process.execPath, args, { cwd: dir, env, stdio: ['ignore', 'pipe', 'pipe'] });
  let stderr = '';
  run.stderr.setEncoding('utf8');
  while (!stderr.includes('Waiting for a free place')) stderr += String(await once(run.stderr, 'data'));
  assert.equal((await readdir(dir)).includes('started'), false);
  await giveBack();
  await startedPid(started);
  await writeFile(go, '');
  run.stdout.resume();
  run.stderr.resume();
  assert.deepEqual(await once(run, 'close'), [0, null]);
});

// POSIX reports a closed pipe only to a real write.
if (process.platform === 'win32') {
  test('a run ends with its test files once nobody reads its output', async (t) => {
    const { dir, env, started, args } = await fixture(t);
    const run = spawn(process.execPath, args, { cwd: dir, env, stdio: ['ignore', 'pipe', 'ignore'] });
    const exit = once(run, 'exit');
    const pid = await startedPid(started);
    run.stdout.destroy();
    assert.deepEqual(await exit, [129, null]);
    await ended(pid);
  });

  // POSIX hands the run to another process before it can tell.
  test('a run whose starter ended before it could look ends as well', async (t) => {
    const { dir, env, args } = await fixture(t);
    const starter = startThrough(
      args,
      { cwd: dir, env, stdio: ['ignore', 'pipe', 'ignore'] },
      'child.once("spawn", () => process.exit())'
    );
    starter.stdout.resume();
    // The pipe closes with the last process that holds it, the runner included.
    await once(starter, 'close');
  });
}

test('a run ends with its test files when the process that started it ended', async (t) => {
  const { dir, env, started, args } = await fixture(t);
  const starter = startThrough(args, { cwd: dir, env, stdio: ['ignore', 'pipe', 'ignore'] });
  const pid = await startedPid(started);
  // The pipe closes with the last process that holds it, the runner included.
  const closed = once(starter, 'close');
  starter.stdout.resume();
  starter.kill('SIGKILL');
  await ended(pid);
  await closed;
});

test('a run with its output in a file outlives the process that started it', async (t) => {
  const { dir, env, started, go, args } = await fixture(t);
  const output = join(dir, 'output.txt');
  const fd = openSync(output, 'w');
  const starter = startThrough(args, { cwd: dir, env, stdio: ['ignore', fd, fd] });
  await startedPid(started);
  starter.kill('SIGKILL');
  await once(starter, 'exit');
  // Longer than the run takes between two looks for its owner.
  await delay(2500);
  await writeFile(go, '');
  while (!(await readFile(output, 'utf8')).includes('0 failed, 0 flaky')) await delay(50);
});

test('the test files of a run end with it when the runner itself is killed', async (t) => {
  const { dir, env, started, args } = await fixture(t, 'lasting.test.mjs');
  const run = spawn(process.execPath, args, { cwd: dir, env, stdio: 'ignore' });
  const pid = await startedPid(started);
  run.kill('SIGKILL');
  await ended(pid);
});
