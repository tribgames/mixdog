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
import { recordGatePass } from './lib/gate-pass-record.mjs';
import { waitForFile } from './lib/wait-for-file.mjs';

const here = fileURLToPath(new URL('.', import.meta.url));
const DAY_MS = 24 * 60 * 60 * 1000;

async function stubbedCheckout(t, { desktopScripts = {} } = {}) {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-gate-local-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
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

test('desktop typecheck and build:fast run concurrently as two pool units and either failure fails desktop', async (t) => {
  const rendezvousDir = await mkdtemp(join(tmpdir(), 'mixdog-gate-rendezvous-'));
  const tempRoot = await mkdtemp(join(tmpdir(), 'mixdog-gate-local-par-'));
  t.after(() => rm(rendezvousDir, { recursive: true, force: true }));
  t.after(() => rm(tempRoot, { recursive: true, force: true }));

  // The gate hands both commands to workers at once (with no timing history a command unit's estimate leads the
  // queue, and four workers take all three command units first), so the only thing between their starts is process
  // start-up (npm, a shell, node), which a loaded machine stretches without bound: the rendezvous waits for its peer
  // with no deadline of its own. A gate that ran them one after the other would never end, and the test runner's
  // per-test timeout reports that.
  const barrier = join(rendezvousDir, 'barrier.mjs');
  await writeFile(
    barrier,
    [
      "import { existsSync, writeFileSync } from 'node:fs';",
      "import { join } from 'node:path';",
      'const [dir, self, peer] = process.argv.slice(2);',
      'writeFileSync(join(dir, self), "ready");',
      'while (!existsSync(join(dir, peer))) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);',
    ].join('\n')
  );
  const parallelRoot = await stubbedCheckout(t, {
    desktopScripts: {
      typecheck: `node "${barrier}" "${rendezvousDir}" typecheck build`,
      'build:fast': `node "${barrier}" "${rendezvousDir}" build typecheck`,
    },
  });
  const okRun = await runGate(parallelRoot, tempRoot, ['--test-concurrency=4']);
  assert.equal(okRun.code, 0, okRun.stdout);
  assert.match(okRun.stdout, /^PASS {2}desktop {2}\S+ \(.+?, 2\/2 units\)/m);

  for (const failing of ['typecheck', 'build:fast']) {
    const failRoot = await stubbedCheckout(t, {
      desktopScripts: { [failing]: 'node -e "process.exit(1)"' },
    });
    const failRun = await runGate(failRoot, tempRoot, ['--test-concurrency=4']);
    assert.equal(failRun.code, 1, `${failing} failure must fail gate:local:\n${failRun.stdout}`);
    assert.match(failRun.stdout, /^FAIL {2}desktop {2}/m, failRun.stdout);
  }
});

async function privateDir(t, prefix) {
  const dir = await mkdtemp(join(tmpdir(), prefix));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return dir;
}

test("a lane's npm pre script runs once, before the first shard of every lane that has it", async (t) => {
  const events = await privateDir(t, 'mixdog-gate-events-');
  const tempRoot = await privateDir(t, 'mixdog-gate-local-pre-');
  const prep = join(tempRoot, 'prep.mjs');
  await writeFile(
    prep,
    "import { writeFileSync } from 'node:fs'; writeFileSync(`${process.env.STUB_EVENTS}/prep-${process.pid}`, '');"
  );
  const root = await stubbedCheckout(t, {
    desktopScripts: { pretest: `node "${prep}"`, 'pretest:slow': `node "${prep}"` },
  });
  const run = await runGate(root, tempRoot, ['--test-concurrency=4'], { STUB_EVENTS: events });
  assert.equal(run.code, 0, run.stdout);
  const names = await readdir(events);
  assert.equal(names.filter((name) => name.startsWith('prep-')).length, 1, names.join(', '));
  const desktopShards = names.filter((name) => name.startsWith('shard-desktop-'));
  assert.equal(desktopShards.length, 2, names.join(', '));
  for (const name of desktopShards) assert.match(name, /-saw-1$/, 'a desktop shard started before its prerequisite');
  const caches = await Promise.all(desktopShards.map((name) => readFile(join(events, name), 'utf8')));
  assert.ok(caches[0].startsWith(join(tempRoot, 'mixdog-gate-resources-')), 'bundle cache belongs to this gate');
  assert.equal(caches[1], caches[0]);
});

test('a failed prerequisite fails its lanes without running them, and the other lanes still run and pass', async (t) => {
  const events = await privateDir(t, 'mixdog-gate-events-');
  const tempRoot = await privateDir(t, 'mixdog-gate-local-prefail-');
  const fail = 'node -e "process.exit(3)"';
  const root = await stubbedCheckout(t, { desktopScripts: { pretest: fail, 'pretest:slow': fail } });
  const run = await runGate(root, tempRoot, ['--test-concurrency=4'], { STUB_EVENTS: events });
  assert.equal(run.code, 1, run.stdout);
  assert.match(run.stdout, /^FAIL {2}desktop-tests-fast {2}/m, run.stdout);
  assert.match(run.stdout, /^FAIL {2}desktop-tests-slow {2}/m, run.stdout);
  assert.match(run.stdout, /RUN FAILED: desktop-tests-fast\.1 not run: its prerequisite npm run pretest/, run.stdout);
  assert.match(run.stdout, /^PASS {2}runtime {2}/m, run.stdout);
  assert.match(run.stdout, /^PASS {2}runtime-slow {2}/m, run.stdout);
  const names = await readdir(events);
  assert.deepEqual(
    names.filter((name) => name.startsWith('shard-desktop-')),
    []
  );
  assert.equal(names.filter((name) => name.startsWith('shard-root-')).length, 2, names.join(', '));
});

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

test('a failed run of a commit withdraws the pass an earlier run recorded for it', async (t) => {
  const tempRoot = await privateDir(t, 'mixdog-gate-local-withdraw-');
  const root = await stubbedCheckout(t);
  git(root, 'init', '-q');
  git(root, 'add', '-A');
  git(root, 'commit', '-qm', 'base');
  const tested = git(root, 'rev-parse', 'HEAD');
  const passed = await runGate(root, tempRoot, ['--test-concurrency=4']);
  assert.equal(passed.code, 0, passed.stdout);
  assert.deepEqual(Object.keys(JSON.parse(await readFile(passFile(root), 'utf8')).passes), [tested]);
  const failed = await runGate(root, tempRoot, ['--test-concurrency=4'], { STUB_FAIL: 'root-fast' });
  assert.equal(failed.code, 1, failed.stdout);
  assert.deepEqual(Object.keys(JSON.parse(await readFile(passFile(root), 'utf8')).passes), []);
  // A run that ends before any unit (a failed pre-check) withdraws it as well.
  assert.equal((await runGate(root, tempRoot, ['--test-concurrency=4'])).code, 0);
  const stopped = await runGate(root, tempRoot, ['--test-concurrency=4'], { STUB_PRECHECK_FAIL: '1' });
  assert.equal(stopped.code, 1, stopped.stdout);
  assert.deepEqual(Object.keys(JSON.parse(await readFile(passFile(root), 'utf8')).passes), []);
});

test('an @test-exclusive file runs while no other unit of the gate runs', async (t) => {
  const runs = await privateDir(t, 'mixdog-gate-runs-');
  const tempRoot = await privateDir(t, 'mixdog-gate-local-exclusive-');
  const root = await stubbedCheckout(t);
  const run = await runGate(root, tempRoot, ['--test-concurrency=4'], { STUB_EXCLUSIVE: '1', STUB_RUNS: runs });
  assert.equal(run.code, 0, run.stdout);
  const recorded = await Promise.all(
    (await readdir(runs)).map(async (name) => JSON.parse(await readFile(join(runs, name), 'utf8')))
  );
  const exclusive = recorded.filter((entry) => entry.files.some((file) => file.endsWith('exclusive.test.mjs')));
  assert.equal(exclusive.length, 1, JSON.stringify(recorded));
  assert.deepEqual(
    exclusive[0].files.map((file) => file.split(/[\\/]/).at(-1)),
    ['exclusive.test.mjs']
  );
  const others = recorded.filter((entry) => entry !== exclusive[0]);
  assert.equal(others.length, 4, JSON.stringify(recorded));
  for (const other of others) {
    assert.ok(
      other.end <= exclusive[0].start || other.start >= exclusive[0].end,
      `${other.files.join(', ')} ran beside the exclusive file`
    );
  }
});

test('--changed-since runs one partial preflight via scripts/test.mjs, forwards stderr verbatim, and leaves passes untouched', async (t) => {
  const root = await stubbedCheckout(t);
  const tempRoot = await privateDir(t, 'mixdog-gate-preflight-');
  for (const dir of ['scripts/ci/coverage', 'src', 'docs', 'apps/desktop/src']) {
    await mkdir(join(root, dir), { recursive: true });
  }
  for (const rel of [
    'test.mjs',
    'ci/receipt.mjs',
    'ci/coverage/evidence.mjs',
    'ci/coverage/ids.mjs',
    'lib/test-summary-reporter.mjs',
    'lib/test-spawn-ledger.mjs',
  ])
    await copyFile(join(here, rel), join(root, 'scripts', rel));
  await rm(join(root, 'exclusive.test.mjs'));
  await writeFile(join(root, 'scripts', 'test-tsx.mjs'), 'export {};\n');

  const logCmd = (tag) => `node -e "require('node:fs').appendFileSync(process.env.CMD_LOG,'${tag}\\n')"`;
  await writeFile(
    join(root, 'package.json'),
    JSON.stringify({
      type: 'module',
      scripts: {
        'typecheck:packages': logCmd('packages'),
        test: 'node scripts/test.mjs',
        'test:slow': 'node scripts/test.mjs --lane slow',
      },
    })
  );
  await writeFile(
    join(root, 'apps', 'desktop', 'package.json'),
    JSON.stringify({
      type: 'module',
      scripts: {
        pretest: logCmd('desktop-pretest'),
        'pretest:slow': logCmd('desktop-pretest'),
        typecheck: logCmd('desktop-typecheck'),
        'build:fast': logCmd('desktop-build'),
        test: 'node ../../scripts/test.mjs',
        'test:slow': 'node ../../scripts/test.mjs --lane slow',
      },
    })
  );

  const makeTest = (label, dep) =>
    `import { appendFileSync } from 'node:fs';\nimport test from 'node:test';\nimport '${dep}';\ntest('${label}', () => { appendFileSync(process.env.EXEC_LOG, '${label}\\n'); });\n`;
  await writeFile(join(root, 'src', 'slow.mjs'), 'export const v = 1;\n');
  await writeFile(join(root, 'src', 'other.mjs'), 'export const v = 1;\n');
  await writeFile(join(root, 'src', 'untested.mjs'), 'export const v = 1;\n');
  await writeFile(join(root, 'src', 'slow.slow.test.mjs'), makeTest('root-slow', './slow.mjs'));
  await writeFile(join(root, 'src', 'other.test.mjs'), makeTest('other-fast', './other.mjs'));
  await writeFile(join(root, 'src', 'other.slow.test.mjs'), makeTest('other-slow', './other.mjs'));
  await writeFile(join(root, 'scripts', 'only.mjs'), 'export const v = 1;\n');
  await writeFile(join(root, 'scripts', 'only.test.mjs'), `// @test-exclusive\n${makeTest('root-excl', './only.mjs')}`);
  await writeFile(join(root, 'apps', 'desktop', 'src', 'desk.mjs'), 'export const v = 1;\n');
  await writeFile(join(root, 'apps', 'desktop', 'src', 'desk-other.mjs'), 'export const v = 1;\n');
  await writeFile(join(root, 'apps', 'desktop', 'src', 'desk.slow.test.mjs'), makeTest('desk-slow', './desk.mjs'));
  await writeFile(join(root, 'apps', 'desktop', 'src', 'desk.test.mjs'), makeTest('desk-fast', './desk-other.mjs'));
  await writeFile(join(root, 'docs', 'note.md'), 'v1\n');
  git(root, 'init', '-q');
  git(root, 'add', '-A');
  git(root, 'commit', '-qm', 'base');
  const base = git(root, 'rev-parse', 'HEAD');

  for (const [rel, body] of [
    ['src/slow.mjs', 'export const v = 2;\n'],
    ['src/untested.mjs', 'export const v = 2;\n'],
    ['scripts/only.mjs', 'export const v = 2;\n'],
    ['apps/desktop/src/desk.mjs', 'export const v = 2;\n'],
    ['docs/note.md', 'v2\n'],
  ])
    await writeFile(join(root, rel), body);
  git(root, 'add', '-A');
  git(root, 'commit', '-qm', 'change');

  assert.equal(recordGatePass(passFile(root), base), null);
  const passBefore = await readFile(passFile(root), 'utf8');
  const timingsFile = join(root, '.git', 'mixdog-gate-timings.json');
  await writeFile(timingsFile, JSON.stringify({ version: 1, ms: { 'src/other.test.mjs': 4321 } }));
  const execLog = join(tempRoot, 'exec.log');
  const cmdLog = join(tempRoot, 'cmd.log');

  const run = await runGate(root, tempRoot, ['--test-concurrency=4', '--changed-since', 'HEAD~1..HEAD'], {
    EXEC_LOG: execLog,
    CMD_LOG: cmdLog,
  });

  assert.equal(run.code, 0, `${run.stdout}\n${run.stderr}`);
  assert.deepEqual(
    (await readFile(execLog, 'utf8')).trim().split('\n').sort(),
    ['desk-slow', 'root-excl', 'root-slow'],
    run.stdout
  );
  assert.deepEqual(
    (await readFile(cmdLog, 'utf8')).trim().split('\n').sort(),
    ['desktop-build', 'desktop-pretest', 'desktop-typecheck', 'packages'],
    run.stdout
  );
  assert.match(run.stdout, /gate:local preflight summary \(partial; NOT a full pass\)/);
  assert.match(run.stdout, /SKIP {2}desktop-tests-fast {2}0 selected test file\(s\)/);
  assert.match(run.stdout, /Result: PREFLIGHT PASS \(partial; NOT a full pass\)/);
  assert.match(run.stdout, /Pass record: untouched/);
  assert.match(
    run.stderr,
    /\[gate:local\] runtime \(--changed-since HEAD~1\.\.HEAD\):\n--changed: \d+ changed file\(s\) not accounted for/
  );
  assert.match(run.stderr, / {2}docs\/note\.md \(outside this package\)/);
  assert.match(run.stderr, / {2}src\/untested\.mjs \(no test reaches it\)/);
  assert.match(run.stderr, /\[gate:local\] desktop-tests-fast \(--changed-since HEAD~1\.\.HEAD\):/);
  assert.match(run.stderr, / {2}\.\.\/\.\.\/docs\/note\.md \(outside this package\)/);
  assert.equal(await readFile(passFile(root), 'utf8'), passBefore);
  assert.deepEqual(await passesOf(root), [base]);
  assert.equal(JSON.parse(await readFile(timingsFile, 'utf8')).ms['src/other.test.mjs'], 4321);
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
  assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' });
});
