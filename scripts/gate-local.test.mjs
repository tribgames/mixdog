// Runs scripts/gate-local.mjs from a stubbed checkout (every build and check
// command is a no-op; the test runner stand-in lists one file per lane and
// runs nothing), with its temp root pointed at a private directory.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, readdir, readFile, rm, utimes, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const here = fileURLToPath(new URL('.', import.meta.url));
const DAY_MS = 24 * 60 * 60 * 1000;

async function stubbedCheckout(t, { desktopScripts = {} } = {}) {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-gate-local-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  await mkdir(join(root, 'scripts', 'lib'), { recursive: true });
  await mkdir(join(root, 'apps', 'desktop'), { recursive: true });
  await copyFile(join(here, 'gate-local.mjs'), join(root, 'scripts', 'gate-local.mjs'));
  for (const name of [
    'gate-pass-record.mjs',
    'gate-scheduler.mjs',
    'gate-timing-reporter.mjs',
    'run-node-tests.mjs',
    'stale-temp.mjs',
    'test-failure-records.mjs',
    'test-failure-summary.mjs',
  ])
    await copyFile(join(here, 'lib', name), join(root, 'scripts', 'lib', name));
  await writeFile(join(root, 'scripts', 'check-changelog-locales.mjs'), '');
  await writeFile(join(root, 'scripts', 'check-machine-paths.mjs'), '');
  // Stand-in for scripts/test.mjs: `--list` prints one file of the selected
  // lane in the real runner's `<lane> <file>` form, so every lane gets a
  // shard; running a shard passes without running anything. With
  // STUB_EVENTS set, a shard leaves a file there naming its lane and how many
  // prerequisite runs (`prep-*` files) it saw; the lane named by
  // STUB_COMMIT_IN commits to the checkout while it runs.
  await writeFile(
    join(root, 'scripts', 'test.mjs'),
    [
      "import { spawnSync } from 'node:child_process';",
      "import { readdirSync, writeFileSync } from 'node:fs';",
      "import { join } from 'node:path';",
      "const slow = process.argv.includes('slow');",
      "const lane = `${process.cwd().endsWith('desktop') ? 'desktop' : 'root'}-${slow ? 'slow' : 'fast'}`;",
      "if (process.argv.includes('--list')) console.log(slow ? 'slow  stub.slow.test.mjs' : 'fast  stub.test.mjs');",
      'else {',
      '  const events = process.env.STUB_EVENTS;',
      "  const preps = events ? readdirSync(events).filter((name) => name.startsWith('prep-')).length : 0;",
      "  if (events) writeFileSync(join(events, `shard-${lane}-${process.pid}-saw-${preps}`), '');",
      '  if (process.env.STUB_COMMIT_IN === lane)',
      "    spawnSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', 'commit', '--allow-empty', '-qm', 'mid-run'], { cwd: process.env.STUB_ROOT });",
      '}',
    ].join('\n')
  );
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
    child.stdout.on('data', (chunk) => (stdout += chunk));
    child.on('error', reject);
    child.on('close', (code) => resolve({ code, stdout }));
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

  const barrier = join(rendezvousDir, 'barrier.mjs');
  await writeFile(
    barrier,
    [
      "import { existsSync, writeFileSync } from 'node:fs';",
      "import { join } from 'node:path';",
      'const [dir, self, peer] = process.argv.slice(2);',
      'writeFileSync(join(dir, self), "ready");',
      'const deadline = Date.now() + 5_000;',
      'while (!existsSync(join(dir, peer))) {',
      '  if (Date.now() > deadline) { console.error(`peer ${peer} never started concurrently`); process.exit(2); }',
      '  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);',
      '}',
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

test('a pass is recorded only for the commit that was checked out clean for the whole run', async (t) => {
  const git = (cwd, ...args) => {
    const result = spawnSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd, encoding: 'utf8' });
    assert.equal(result.status, 0, result.stderr);
    return result.stdout.trim();
  };
  const passesOf = async (root) => {
    try {
      return Object.keys(JSON.parse(await readFile(join(root, '.git', 'mixdog-gate-passes.json'), 'utf8')).passes);
    } catch {
      return [];
    }
  };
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
