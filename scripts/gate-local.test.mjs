// Runs scripts/gate-local.mjs from a stubbed checkout (every build and check
// command is a no-op; the test runner stand-in lists one file per lane and
// runs nothing), with its temp root pointed at a private directory.
// @test-input ./gate-local.mjs
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, readdir, readFile, rm, utimes, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { waitForExit } from './lib/wait-for-exit.mjs';
import { waitForFile } from './lib/wait-for-file.mjs';

const here = fileURLToPath(new URL('.', import.meta.url));
const DAY_MS = 24 * 60 * 60 * 1000;

async function stubbedCheckout(t, { desktopScripts = {} } = {}) {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-gate-local-test-'));
  // Windows holds the folder a process ran in for a moment after it ends.
  t.after(() => rm(root, { recursive: true, force: true, maxRetries: 10 }));
  await mkdir(join(root, 'scripts', 'lib'), { recursive: true });
  await mkdir(join(root, 'scripts', 'ci'), { recursive: true });
  await copyFile(
    join(here, 'ci', 'desktop-shard-weights.json'),
    join(root, 'scripts', 'ci', 'desktop-shard-weights.json')
  );
  await mkdir(join(root, 'apps', 'desktop'), { recursive: true });
  await copyFile(join(here, 'gate-local.mjs'), join(root, 'scripts', 'gate-local.mjs'));
  for (const name of [
    'changed-tests.mjs',
    'duration-history.mjs',
    'explicit-test-files.mjs',
    'gate-pass-record.mjs',
    'gate-scheduler.mjs',
    'gate-timing-reporter.mjs',
    'run-node-tests.mjs',
    'stale-temp.mjs',
    'test-browser-pool.mjs',
    'test-failure-records.mjs',
    'test-failure-summary.mjs',
    'test-places.mjs',
    'test-run-owner.mjs',
    'test-timing-reporter.mjs',
    'weighted-shard.mjs',
  ])
    await copyFile(join(here, 'lib', name), join(root, 'scripts', 'lib', name));
  await writeFile(join(root, 'scripts', 'check-changelog-locales.mjs'), '');
  await mkdir(join(root, 'scripts', 'ci', 'coverage'), { recursive: true });
  await writeFile(join(root, 'scripts', 'ci', 'coverage', 'cli.mjs'), '');
  await writeFile(
    join(root, 'scripts', 'check-machine-paths.mjs'),
    'if (process.env.STUB_PRECHECK_FAIL) process.exit(1);\n'
  );
  // Stand-in for scripts/test.mjs: `--list` prints one file of the selected
  // lane in the real runner's `<lane> <file>` form, so every lane gets a
  // shard; running a shard passes without running anything. With
  // STUB_EVENTS set, a shard leaves a file there naming its lane and how many
  // prerequisite runs (`prep-*` files) it saw; the lane named by
  // STUB_COMMIT_IN commits to the checkout while it runs, and the one named by
  // STUB_FAIL fails. With STUB_EXCLUSIVE set, the root fast lane also lists
  // exclusive.test.mjs (which declares `@test-exclusive`); with STUB_RUNS set,
  // a shard takes a moment and records there which files it ran, and when.
  await writeFile(
    join(root, 'scripts', 'test.mjs'),
    [
      "import { spawnSync } from 'node:child_process';",
      "import { readdirSync, writeFileSync } from 'node:fs';",
      "import { join } from 'node:path';",
      "const slow = process.argv.includes('slow');",
      "const lane = `${process.cwd().endsWith('desktop') ? 'desktop' : 'root'}-${slow ? 'slow' : 'fast'}`;",
      "if (process.argv.includes('--list')) {",
      "  console.log(slow ? 'slow  stub.slow.test.mjs' : 'fast  stub.test.mjs');",
      "  if (process.env.STUB_EXCLUSIVE && lane === 'root-fast') console.log('fast  exclusive.test.mjs');",
      '} else {',
      '  const events = process.env.STUB_EVENTS;',
      "  const preps = events ? readdirSync(events).filter((name) => name.startsWith('prep-')).length : 0;",
      "  if (events) writeFileSync(join(events, `shard-${lane}-${process.pid}-saw-${preps}`), process.env.MIXDOG_GATE_BUNDLE_CACHE_DIR ?? '');",
      '  if (process.env.STUB_RUNS) {',
      '    const start = Date.now();',
      '    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 400);',
      "    const files = process.argv.filter((arg) => arg.endsWith('.test.mjs'));",
      '    writeFileSync(join(process.env.STUB_RUNS, `run-${process.pid}.json`), JSON.stringify({ files, start, end: Date.now() }));',
      '  }',
      '  if (process.env.STUB_COMMIT_IN === lane)',
      "    spawnSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', 'commit', '--allow-empty', '-qm', 'mid-run'], { cwd: process.env.STUB_ROOT });",
      '  if (process.env.STUB_FAIL === lane) process.exit(1);',
      '}',
    ].join('\n')
  );
  await writeFile(join(root, 'exclusive.test.mjs'), '// @test-exclusive\n');
  const noop = 'node -e 0';
  await writeFile(
    join(root, 'package.json'),
    JSON.stringify({
      scripts: {
        'typecheck:packages': noop,
        test: 'node scripts/test.mjs',
        'test:slow': 'node scripts/test.mjs --lane slow',
      },
    })
  );
  await writeFile(
    join(root, 'apps', 'desktop', 'package.json'),
    JSON.stringify({
      scripts: {
        typecheck: noop,
        'build:fast': noop,
        test: 'node ../../scripts/test.mjs',
        'test:slow': 'node ../../scripts/test.mjs --lane slow',
        ...desktopScripts,
      },
    })
  );
  return root;
}

function runGate(root, tempRoot, extraArgs = [], extraEnv = {}) {
  // The stub checkout is no git work tree, and no enclosing one may stand in
  // for it: the gate then keeps no timing history anywhere.
  const env = {
    ...process.env,
    TEMP: tempRoot,
    TMP: tempRoot,
    TMPDIR: tempRoot,
    GIT_CEILING_DIRECTORIES: dirname(root),
    ...extraEnv,
  };
  delete env.MIXDOG_TEST_CONCURRENCY;
  delete env.NODE_TEST_CONTEXT;
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [join(root, 'scripts', 'gate-local.mjs'), ...extraArgs], {
      cwd: root,
      env,
      windowsHide: true,
    });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => (stdout += chunk));
    child.stderr.on('data', (chunk) => (stderr += chunk));
    child.on('error', reject);
    child.on('close', (code) => resolve({ code, stdout, stderr }));
  });
}

async function aged(dir, ageMs) {
  await mkdir(dir);
  await writeFile(join(dir, 'file'), 'x');
  const when = new Date(Date.now() - ageMs);
  await utimes(dir, when, when);
}

test('concurrent gate runs keep separate log dirs, and a start sweeps only stale gate dirs', async (t) => {
  const root = await stubbedCheckout(t);
  const tempRoot = await mkdtemp(join(tmpdir(), 'mixdog-gate-local-temp-'));
  t.after(() => rm(tempRoot, { recursive: true, force: true }));
  await aged(join(tempRoot, 'mixdog-gate-local-stale'), 4 * DAY_MS);
  await aged(join(tempRoot, 'mixdog-gate-resources-stale'), 4 * DAY_MS);
  await aged(join(tempRoot, 'mixdog-gate-local-fresh'), DAY_MS);

  const runs = await Promise.all([runGate(root, tempRoot), runGate(root, tempRoot)]);
  const logDirs = runs.map((run) => {
    assert.equal(run.code, 0, run.stdout);
    return /logs: (.+)$/m.exec(run.stdout)[1];
  });
  assert.notEqual(logDirs[0], logDirs[1]);
  for (const [index, run] of runs.entries()) {
    // Every summary line names a log inside this run's own directory, and it
    // exists: one per lane (four test lanes, desktop, packages).
    const printed = [...run.stdout.matchAll(/^PASS {2}\S+ {2}\S+ \(.+?\) {2}(.+)$/gm)].map((match) => match[1]);
    assert.equal(printed.length, 6, run.stdout);
    const names = await readdir(logDirs[index]);
    assert.equal(names.length, 6);
    assert.ok(names.includes('packages.log'), 'the package typecheck has a recorded gate result');
    for (const path of printed)
      assert.ok(path.startsWith(logDirs[index]) && names.includes(path.split(/[\\/]/).at(-1)));
  }
  // Stale gate dirs are gone; the fresh one, both runs' log dirs remain, and
  // the per-run resources dirs were removed by their runs.
  assert.deepEqual(
    (await readdir(tempRoot)).filter((name) => name.startsWith('mixdog-gate-')).sort(),
    ['mixdog-gate-local-fresh', ...logDirs.map((dir) => dir.split(/[\\/]/).at(-1))].sort()
  );
});

async function privateDir(t, prefix) {
  const dir = await mkdtemp(join(tmpdir(), prefix));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return dir;
}

const git = (cwd, ...args) => {
  const result = spawnSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], {
    cwd,
    encoding: 'utf8',
    windowsHide: true,
  });
  assert.equal(result.status, 0, result.stderr || result.stdout);
  return result.stdout.trim();
};
const passFile = (root) => join(root, '.git', 'mixdog-gate-passes.json');
const passesOf = async (root) => {
  try {
    return Object.keys(JSON.parse(await readFile(passFile(root), 'utf8')).passes);
  } catch {
    return [];
  }
};

test('a pass is recorded only for the commit that was checked out clean for the whole run', async (t) => {
  const tempRoot = await privateDir(t, 'mixdog-gate-local-pass-');
  for (const commitMidRun of [false, true]) {
    const root = await stubbedCheckout(t);
    git(root, 'init', '-q');
    git(root, 'add', '-A');
    git(root, 'commit', '-qm', 'base');
    const tested = git(root, 'rev-parse', 'HEAD');
    const run = await runGate(root, tempRoot, ['--test-concurrency=4'], {
      STUB_ROOT: root,
      ...(commitMidRun ? { STUB_COMMIT_IN: 'root-fast' } : {}),
    });
    assert.equal(run.code, 0, run.stdout);
    const head = git(root, 'rev-parse', 'HEAD');
    assert.equal(head !== tested, commitMidRun, 'the stub commits exactly when asked to');
    assert.deepEqual(await passesOf(root), commitMidRun ? [] : [tested], run.stdout);
  }
});

test('a gate whose starter ended takes its build with it', async (t) => {
  const root = await stubbedCheckout(t, { desktopScripts: { 'build:fast': 'node lasting.mjs' } });
  const started = join(root, 'apps', 'desktop', 'started');
  await writeFile(
    join(root, 'apps', 'desktop', 'lasting.mjs'),
    `import { renameSync, writeFileSync } from 'node:fs';
writeFileSync('started.tmp', String(process.pid));
renameSync('started.tmp', 'started');
setInterval(() => {}, 1000);
`
  );
  const env = { ...process.env, TEMP: root, TMP: root, TMPDIR: root, GIT_CEILING_DIRECTORIES: dirname(root) };
  for (const name of ['CI', 'NODE_TEST_CONTEXT', 'npm_lifecycle_event']) delete env[name];
  const gate = JSON.stringify([join(root, 'scripts', 'gate-local.mjs'), '--test-concurrency=4']);
  // Windows would otherwise end a child of Node with its parent.
  const starter = spawn(
    process.execPath,
    [
      '-e',
      `require('node:child_process').spawn(process.execPath, ${gate}, { stdio: 'inherit', detached: true, windowsHide: true });
       setInterval(() => {}, 1000);`,
    ],
    { cwd: root, env, stdio: ['ignore', 'pipe', 'inherit'] }
  );
  starter.stdout.resume();
  const closed = new Promise((resolve) => starter.once('close', resolve));
  await waitForFile(started, 60_000);
  const pid = Number(await readFile(started, 'utf8'));
  starter.kill('SIGKILL');
  // The pipe closes with the last process that holds it, the gate included.
  await closed;
  await waitForExit(pid);
});
