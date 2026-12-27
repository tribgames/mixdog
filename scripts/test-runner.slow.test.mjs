import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { getSystemErrorMap } from 'node:util';
import { failureRecord } from './lib/test-failure-records.mjs';
import { formatFailureSummary, policyLine, SUMMARY_TAG } from './lib/test-failure-summary.mjs';
import { discoverTestFiles, parseArgs, USAGE } from './test.mjs';
import { selectChangedTests } from './lib/changed-tests.mjs';

const runnerUrl = new URL('./test.mjs', import.meta.url);
const runnerPath = fileURLToPath(runnerUrl);
const spawnLedgerUrl = new URL('./lib/test-spawn-ledger.mjs', import.meta.url).href;

async function fixture(t, entries) {
  const cwd = await mkdtemp(join(tmpdir(), 'mixdog-test-runner-'));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  for (const [relative, content] of Object.entries(entries)) {
    const path = join(cwd, relative);
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, content);
  }
  return cwd;
}

function runNode(cwd, args, overrides = {}) {
  const env = { ...process.env, ...overrides };
  delete env.NODE_TEST_CONTEXT;
  // MIXDOG_TEST_CONCURRENCY makes the runner add a --test-concurrency flag;
  // these tests pin the runner's own argv.
  delete env.MIXDOG_TEST_CONCURRENCY;
  // The local default re-runs failed files; these tests pin the strict policy.
  env.MIXDOG_TEST_RERUN_FAILED = '0';
  const result = spawnSync(process.execPath, args, { cwd, env, encoding: 'utf8', timeout: 10_000 });
  assert.ifError(result.error);
  assert.equal(result.signal, null);
  return result;
}

test('--changed selects the tests whose static imports reach a changed file', async (t) => {
  const cwd = await fixture(t, {
    'src/a.mjs': 'export const a = 1;\n',
    'src/b.mjs': "import { a } from './a.mjs';\nexport const b = a;\n",
    'src/c.ts': 'export const c = 1;\n',
    'src/d.mjs': "export * from './c';\n",
    'src/cycle-x.mjs': "import './cycle-y.mjs';\nimport {\n  a,\n} from './a.mjs';\n",
    'src/cycle-y.mjs': "import './cycle-x.mjs';\n",
    'src/one.test.mjs': "import { b } from './b.mjs';\n",
    'src/two.test.mjs': "const d = await import('./d.mjs');\n",
    'src/three.test.mjs': "import './cycle-y.mjs';\n",
    'src/four.test.mjs': "import assert from 'node:assert';\n",
    'src/notes.md': 'read at run time\n',
    'src/fixtures/probe.ps1': 'Write-Output 1\n',
    'src/worker.cjs': 'module.exports = 1;\n',
    'src/five.test.mjs':
      "const probe = new URL('./fixtures/probe.ps1', import.meta.url);\nconst worker = require('./worker.cjs');\n",
  });
  const tests = [
    'src/five.test.mjs',
    'src/four.test.mjs',
    'src/one.test.mjs',
    'src/three.test.mjs',
    'src/two.test.mjs',
  ];
  // Through a plain import, and through a cycle that reaches the same module.
  assert.deepEqual(selectChangedTests(tests, ['src/a.mjs', 'src/notes.md'], cwd), {
    selected: ['src/one.test.mjs', 'src/three.test.mjs'],
    unreached: ['src/notes.md'],
  });
  // An extensionless re-export behind a dynamic import, and a changed test file itself.
  assert.deepEqual(selectChangedTests(tests, ['src/c.ts'], cwd).selected, ['src/two.test.mjs']);
  assert.deepEqual(selectChangedTests(tests, ['src/four.test.mjs'], cwd).selected, ['src/four.test.mjs']);
  // A fixture resolved against import.meta.url and a required module are edges too.
  assert.deepEqual(selectChangedTests(tests, ['src/fixtures/probe.ps1', 'src/worker.cjs'], cwd), {
    selected: ['src/five.test.mjs'],
    unreached: [],
  });
  // An empty change set selects nothing and never reads the import graph.
  assert.deepEqual(
    selectChangedTests(tests, [], cwd, () => assert.fail('graph read for an empty change set')),
    { selected: [], unreached: [] }
  );
  assert.equal(parseArgs(['--changed', 'src']).changed, true);
  assert.match(USAGE, /--changed/);
});

test('a test file whose process exits non-zero or dies on a signal names how it ended on its FAILED line', async (t) => {
  // The shape node gives a file whose process ended badly: no failing test,
  // only "test failed" with the exit code and signal on the error.
  const fileFailure = (exitCode, signal = null) => ({
    type: 'test:fail',
    data: {
      name: 'crash.test.mjs',
      nesting: 0,
      file: join(process.cwd(), 'src', 'crash.test.mjs'),
      details: { error: { failureType: 'testCodeFailure', exitCode, signal } },
    },
  });
  const record = (event) => failureRecord(event, new Map());
  assert.deepEqual(record(fileFailure(3221225794)), {
    file: 'src/crash.test.mjs',
    name: 'crash.test.mjs',
    exit: 'test process exited with code 3221225794 (0xC0000142)',
  });
  assert.equal(record(fileFailure(null, 'SIGKILL')).exit, 'test process killed by SIGKILL');
  assert.equal(record(fileFailure(7)).exit, 'test process exited with code 7');
  assert.deepEqual(record(fileFailure(0)), { file: 'src/crash.test.mjs', name: 'crash.test.mjs' });
  assert.equal(
    formatFailureSummary({ failed: [record(fileFailure(3221225794))], exitCode: 1 }).split('\n')[1],
    `${SUMMARY_TAG} FAILED src/crash.test.mjs > crash.test.mjs (test process exited with code 3221225794 (0xC0000142))`
  );

  // Through the runner: a real process exit beside an ordinary failing test,
  // whose line stays exactly as it was.
  const cwd = await fixture(t, {
    'src/exits.test.mjs': 'process.exit(7);\n',
    'src/fails.test.mjs': `
      import test from 'node:test';
      test('fails', () => { throw new Error('ordinary failure'); });
    `,
  });
  const run = runNode(cwd, [runnerPath]);
  t.after(() => rm(dirname(/^Full test log: (.+)$/m.exec(run.stderr)[1]), { recursive: true, force: true }));
  assert.equal(run.status, 1, run.stdout);
  assert.deepEqual(
    run.stdout.split('\n').filter((line) => line.startsWith(`${SUMMARY_TAG} FAILED`)),
    [
      `${SUMMARY_TAG} FAILED src/exits.test.mjs > ${join('src', 'exits.test.mjs')} (test process exited with code 7)`,
      `${SUMMARY_TAG} FAILED src/fails.test.mjs > fails`,
    ]
  );
});

test('discovery covers the package root, src, scripts, lib and deploy, excludes whole directory segments, and sorts paths', async (t) => {
  const cwd = await fixture(t, {
    'src/a.test.mjs': '',
    // apps/relay keeps its suites beside its entry point and in lib/ + deploy/.
    'lib/leg.test.mjs': '',
    'deploy/release.test.mjs': '',
    'src/feature.slow.test.mjs': '',
    'src/feature.live.test.mjs': '',
    'src/fixtures/node_modules-like/kept.test.mjs': '',
    'src/targeted/kept-test.mjs': '',
    'scripts/b-test.mjs': '',
    'scripts/nested/c.test.mjs': '',
    'src/plain.mjs': '',
    'src/noop.test.jsx': '',
    'src/noop.test.ts': '',
    'outside.test.mjs': '',
    'packages/protocol/test/rule.test.ts': '',
    'apps/mixdogd-npm/test/launcher.test.mjs': '',
    'apps/desktop/src/ignored.test.mjs': '',
    'src/node_modules/ignored.test.mjs': '',
    'src/.runtime/ignored.test.mjs': '',
    'src/out/ignored.test.mjs': '',
    'src/dist/ignored.test.mjs': '',
    'src/target/ignored.test.mjs': '',
    'scripts/nested/node_modules/ignored.test.mjs': '',
    'scripts/nested/target/ignored-test.mjs': '',
  });
  assert.deepEqual(await discoverTestFiles(cwd), [
    'apps/mixdogd-npm/test/launcher.test.mjs',
    'deploy/release.test.mjs',
    'lib/leg.test.mjs',
    // The package root is shallow, so a nested workspace package (apps/desktop
    // above) never joins the invoking package's suite.
    'outside.test.mjs',
    'packages/protocol/test/rule.test.ts',
    'scripts/b-test.mjs',
    'scripts/nested/c.test.mjs',
    'src/a.test.mjs',
    'src/feature.live.test.mjs',
    'src/feature.slow.test.mjs',
    'src/fixtures/node_modules-like/kept.test.mjs',
    'src/targeted/kept-test.mjs',
  ]);
});

test('CLI executes a failing test, keeps its full log and names it last in the summary', async (t) => {
  const cwd = await fixture(t, {
    'src/fail.test.mjs': `
      import test from 'node:test';
      test('fails', () => { throw new Error('fixture assertion failure'); });
    `,
  });
  const fail = runNode(cwd, [runnerPath, 'src/fail.test.mjs']);
  assert.equal(fail.status, 1);
  // A failed run keeps the full log its printed path names.
  const failLogPath = /^Full test log: (.+)$/m.exec(fail.stderr)[1];
  t.after(() => rm(dirname(failLogPath), { recursive: true, force: true }));
  assert.match(await readFile(failLogPath, 'utf8'), /fixture assertion failure/);
  assert.match(fail.stdout, /fixture assertion failure/);
  assert.match(fail.stdout, /fail 1/);
  assert.match(fail.stdout, /src\/fail\.test\.mjs\s+\(failed\)/);
  // The block is last and every line names itself, so a filtered log — the
  // way `ℹ fail 1` was once read without a name — still identifies the test.
  const failSummary = fail.stdout.trimEnd().split('\n').slice(-3);
  assert.deepEqual(failSummary, [
    `${SUMMARY_TAG} 1 failed, 0 flaky (every failed test is named below)`,
    `${SUMMARY_TAG} FAILED src/fail.test.mjs > fails`,
    `${SUMMARY_TAG} ${policyLine(0)}`,
  ]);
});

test('a test registered after a still-pending top-level await fails the file instead of vanishing', async (t) => {
  // --test-force-exit ends the process once the tests registered so far finish;
  // a late test (here behind a timer) would otherwise be dropped with exit 0.
  const cwd = await fixture(t, {
    'src/late.test.mjs': `
      import assert from 'node:assert/strict';
      import test from 'node:test';
      test('early', () => {});
      await new Promise((resolve) => setTimeout(resolve, 60_000));
      test('late', () => assert.fail('late test failure'));
    `,
    'src/settled.test.mjs': `
      import test from 'node:test';
      await Promise.resolve();
      test('registered after an await that settles first', () => {});
    `,
  });
  const late = runNode(cwd, [runnerPath, 'src/late.test.mjs']);
  assert.equal(late.status, 1, late.stdout);
  assert.match(late.stdout, /force-exited before the file's top-level evaluation completed/);
  assert.match(late.stdout, /an await that never settles is treated the same way/);
  assert.match(late.stdout, /src\/late\.test\.mjs\s+\(failed\)/);
  const settled = runNode(cwd, [runnerPath, 'src/settled.test.mjs']);
  assert.equal(settled.status, 0, settled.stdout + settled.stderr);
  assert.match(settled.stdout, /tests 1\b/);
  assert.match(USAGE, /Test-file rule/);
});

test('a test process never signals the pid of a child whose exit it already saw', async (t) => {
  const cwd = await fixture(t, {
    // Loaded before the ledger: records every signal the real kill sent.
    'spy.mjs': `
      const kill = process.kill;
      globalThis.nativeKill = kill;
      globalThis.signalled = [];
      process.kill = (pid, signal) => { const sent = kill.call(process, pid, signal); globalThis.signalled.push([pid, signal]); return sent; };
    `,
    'probe.mjs': `
      import { spawn } from 'node:child_process';
      import { once } from 'node:events';
      // The live child holds its pid first, so the exited one cannot share it.
      const live = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)']);
      const done = spawn(process.execPath, ['-e', '']);
      await once(done, 'exit');
      const outcome = (pid, signal) => {
        try { process.kill(pid, signal); return 'sent'; } catch (error) {
          return { name: error.name, message: error.message, code: error.code, errno: error.errno, syscall: error.syscall };
        }
      };
      const refused = [outcome(done.pid, 0), outcome(done.pid, 'SIGKILL'), outcome(String(done.pid))];
      // Arguments Node rejects are still Node's to reject.
      const invalid = [outcome(done.pid, 'BOGUS'), outcome(done.pid + 0.5, 'SIGKILL')];
      // An object pid reaches Node untouched: its valueOf runs exactly as often
      // as under Node's own kill, so one that answers differently per call
      // gets Node's own outcome.
      const coercions = (killer) => {
        let calls = 0;
        const pid = { valueOf: () => (++calls <= 3 ? process.pid : 0.5) };
        try { killer.call(process, pid, 0); return { calls, sent: true }; } catch (error) { return { calls, code: error.code }; }
      };
      const objectPid = [coercions(globalThis.nativeKill), coercions(process.kill)];
      process.kill(live.pid, 'SIGKILL');
      await once(live, 'exit');
      console.log(JSON.stringify({ refused, invalid, objectPid, signalled: globalThis.signalled, live: live.pid }));
    `,
  });
  const env = { ...process.env, MIXDOG_TEST_FAILURE_RECORDS: join(cwd, 'records.jsonl') };
  delete env.NODE_TEST_CONTEXT;
  const result = spawnSync(process.execPath, ['--import', './spy.mjs', '--import', spawnLedgerUrl, 'probe.mjs'], {
    cwd,
    env,
    encoding: 'utf8',
    timeout: 20_000,
  });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  const { refused, invalid, objectPid, signalled, live } = JSON.parse(result.stdout);
  const [native, guarded] = objectPid;
  assert.equal(native.sent, true, JSON.stringify(native));
  assert.deepEqual(guarded, native);
  // Whatever holds the exited child's pid now is never signalled (a string pid
  // included, as Node accepts one), and the refusal is Node's own failed kill.
  const [esrch] = [...getSystemErrorMap()].find(([, [name]]) => name === 'ESRCH');
  const gone = { name: 'Error', message: 'kill ESRCH', code: 'ESRCH', errno: esrch, syscall: 'kill' };
  assert.deepEqual(refused, [gone, gone, gone]);
  assert.deepEqual(
    invalid.map(({ name, code }) => ({ name, code })),
    [
      { name: 'TypeError', code: 'ERR_UNKNOWN_SIGNAL' },
      { name: 'TypeError', code: 'ERR_INVALID_ARG_TYPE' },
    ]
  );
  // The object pid's signal 0 reached the real kill through the guard.
  assert.deepEqual(signalled, [
    [{}, 0],
    [live, 'SIGKILL'],
  ]);
});
