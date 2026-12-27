import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { IN_PLACE_ENV, PLACES_DIR_ENV } from './test-places.mjs';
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

test('the test files of a run end with it when the runner itself is killed', async (t) => {
  const { dir, env, started, args } = await fixture(t, 'lasting.test.mjs');
  const run = spawn(process.execPath, args, { cwd: dir, env, stdio: 'ignore' });
  const pid = await startedPid(started);
  run.kill('SIGKILL');
  await ended(pid);
});
