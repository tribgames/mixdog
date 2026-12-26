import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { getSystemErrorMap } from 'node:util';
import { createFailureRecorder, failureRecord } from './lib/test-failure-records.mjs';
import { classifyRerunOutcomes, formatFailureSummary, policyLine, SUMMARY_TAG } from './lib/test-failure-summary.mjs';
import { discoverTestFiles, laneOf, laneSelected, parseArgs, selectTestFiles, USAGE } from './test.mjs';
import {
  changedFiles,
  extractImportPreloads,
  normalizeChangedPaths,
  readChangedPathsFile,
  selectChangedTests,
} from './lib/changed-tests.mjs';
import { testIsolationEnv } from './lib/run-node-tests.mjs';

const runnerUrl = new URL('./test.mjs', import.meta.url);
const runnerPath = fileURLToPath(runnerUrl);
const summaryReporterUrl = new URL('./lib/test-summary-reporter.mjs', import.meta.url).href;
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

const cjsEntry = `
  const assert = require('node:assert/strict');
  const test = require('node:test');
  globalThis.cjsRuns = (globalThis.cjsRuns || 0) + 1;
  test('CJS entry runs once and is main', () => {
    assert.equal(globalThis.cjsRuns, 1);
    assert.equal(require.main, module);
  });
`;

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

test('a cold weighted slow shard gives its longest file a worker of its own, dealt first', async (t) => {
  // Each file records the `node --test` that ran it and its place in the runner's queue (the batch its failure records go to).
  const probe = `
    import { writeFileSync } from 'node:fs';
    import { basename } from 'node:path';
    import test from 'node:test';
    test('record worker', () =>
      writeFileSync(
        import.meta.filename + '.worker',
        JSON.stringify({ parent: process.ppid, batch: basename(process.env.MIXDOG_TEST_FAILURE_RECORDS) })
      ));
  `;
  const cwd = await fixture(t, {
    'a.slow.test.mjs': probe,
    'b.slow.test.mjs': probe,
    'z.slow.test.mjs': probe,
    'weights.json': JSON.stringify({ lanes: { slow: { defaultMs: 10, weights: { 'z.slow.test.mjs': 100 } } } }),
  });
  const result = runNode(cwd, [
    runnerPath,
    '--lane=slow',
    '--test-shard=1/1',
    '--shard-weights=weights.json',
    '--test-concurrency=2',
  ]);
  assert.equal(result.status, 0, result.stdout + result.stderr);
  const worker = async (name) => JSON.parse(await readFile(join(cwd, `${name}.slow.test.mjs.worker`), 'utf8'));
  const [a, b, z] = [await worker('a'), await worker('b'), await worker('z')];
  assert.equal(z.batch, 'batch-1.jsonl', 'the longest file takes the first slot');
  assert.deepEqual([a.batch, b.batch].sort(), ['batch-2.jsonl', 'batch-3.jsonl']);
  assert.notEqual(z.parent, a.parent);
  assert.notEqual(z.parent, b.parent);
});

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

test('--changed takes no edge from a statement that is type-only as a whole', async (t) => {
  const cwd = await fixture(t, {
    'src/shape.ts': 'export interface Shape {}\nexport const sides = 4;\n',
    'src/erased.ts':
      "import type { Shape } from './shape';\nimport type Whole from './shape';\nexport type { Shape } from './shape';\nexport type * from './shape';\n",
    'src/loaded.ts': "import { type Shape, sides } from './shape';\nexport const count = sides;\n",
    'src/named-type.ts': "import type from './shape';\n",
    'src/erased.test.mjs': "import './erased.ts';\n",
    'src/loaded.test.mjs': "import './loaded.ts';\n",
    'src/named-type.test.mjs': "import './named-type.ts';\n",
  });
  const tests = ['src/erased.test.mjs', 'src/loaded.test.mjs', 'src/named-type.test.mjs'];
  assert.deepEqual(selectChangedTests(tests, ['src/shape.ts'], cwd).selected, [
    'src/loaded.test.mjs',
    'src/named-type.test.mjs',
  ]);
});

test('lane names are suffix-based, case-sensitive, and default to fast', () => {
  assert.equal(laneOf('src/a.test.mjs'), 'fast');
  assert.equal(laneOf('scripts/a-test.mjs'), 'fast');
  assert.equal(laneOf('src/a.slow.test.mjs'), 'slow');
  assert.equal(laneOf('scripts/a.live.test.mjs'), 'live');
  assert.equal(laneOf('src/a.electron.test.mjs'), 'electron');
  assert.equal(laneOf('src/a.LIVE.test.mjs'), 'fast');
  assert.equal(laneOf('src/electron/a.test.mjs'), 'fast');
  assert.equal(laneOf('src/slow/a.test.mjs'), 'fast');
});

test('the electron lane stays out of the default lane and is selected by name or by all', () => {
  // Electron and window-capture tests need a real desktop and cannot run twice
  // at once, so a plain run never starts them.
  assert.equal(laneSelected('fast', 'electron'), false);
  assert.equal(laneSelected('fast', 'slow'), false);
  assert.equal(laneSelected('fast', 'live'), false);
  assert.equal(laneSelected('electron', 'electron'), true);
  assert.equal(laneSelected('electron', 'fast'), false);
  assert.equal(laneSelected('all', 'electron'), true);
  const files = ['src/a.test.mjs', 'src/overlay.electron.test.mjs', 'src/z.slow.test.mjs'];
  assert.deepEqual(selectTestFiles(files, parseArgs([])), ['src/a.test.mjs']);
  assert.deepEqual(selectTestFiles(files, parseArgs(['--lane=electron'])), ['src/overlay.electron.test.mjs']);
  assert.deepEqual(
    selectTestFiles(files, parseArgs(['--lane=all', '--exclude-lane=electron', '--exclude-lane=slow'])),
    ['src/a.test.mjs']
  );
  assert.throws(() => parseArgs(['--exclude-lane=nightly']), {
    message: 'unknown excluded lane "nightly" (fast|slow|live|electron)',
  });
  assert.throws(() => parseArgs(['--exclude-lane=all']), {
    message: 'unknown excluded lane "all" (fast|slow|live|electron)',
  });
});

test('arguments preserve defaults, flag forwarding, last lane, and normalized filters', () => {
  assert.deepEqual(parseArgs([]), { lane: 'fast', list: false, nodeArgs: [], filters: [] });
  assert.deepEqual(
    parseArgs([
      '--lane',
      'slow',
      '--lane=all',
      '--list',
      '--import',
      'setup.mjs',
      '--import=other.mjs',
      '--test-name-pattern=chosen',
      '--test-only',
      'src\\nested',
      'scripts/example',
    ]),
    {
      lane: 'all',
      list: true,
      nodeArgs: ['--import', 'setup.mjs', '--import=other.mjs', '--test-name-pattern=chosen', '--test-only'],
      filters: ['src/nested', 'scripts/example'],
    }
  );
  assert.throws(() => parseArgs(['--lane=nightly']), {
    message: 'unknown lane "nightly" (fast|slow|live|electron|all)',
  });
  assert.throws(() => parseArgs(['--lane']), {
    message: 'unknown lane "undefined" (fast|slow|live|electron|all)',
  });
});

test('re-run, exclusion and help flags stay opt-in and reject unusable values', () => {
  // (absent flags leaving the options untouched is pinned by the defaults case above)
  assert.equal(parseArgs(['--rerun-failed', '3']).rerunFailed, 3);
  assert.equal(parseArgs(['--rerun-failed=0']).rerunFailed, 0);
  assert.deepEqual(parseArgs(['--exclude-lane=electron', '--exclude-lane', 'slow']).excludeLanes, ['electron', 'slow']);
  assert.equal(parseArgs(['--help']).help, true);
  assert.equal(parseArgs(['-h']).help, true);
  assert.deepEqual(parseArgs(['--rerun-failed', '2', 'src/a']).filters, ['src/a']);
  for (const value of ['x', '-1', '1.5', '']) {
    assert.throws(() => parseArgs([`--rerun-failed=${value}`]), {
      message: `--rerun-failed requires a non-negative integer (got "${value}")`,
    });
  }
  assert.throws(() => parseArgs(['--rerun-failed']), {
    message: '--rerun-failed requires a non-negative integer (got "undefined")',
  });
});

test('failure records name the failing leaf with its suite path, and skip todo and aggregate events', () => {
  const stacks = new Map();
  const file = join(process.cwd(), 'src', 'sample.test.mjs');
  const relativeFile = 'src/sample.test.mjs';
  assert.equal(failureRecord({ type: 'test:start', data: { name: 'outer suite', nesting: 0, file } }, stacks), null);
  assert.equal(failureRecord({ type: 'test:start', data: { name: 'inner case', nesting: 1, file } }, stacks), null);
  assert.deepEqual(failureRecord({ type: 'test:fail', data: { name: 'inner case', nesting: 1, file } }, stacks), {
    file: relativeFile,
    name: 'outer suite > inner case',
  });
  // The suite repeats its child's failure; only the leaf may be named.
  assert.equal(
    failureRecord(
      {
        type: 'test:fail',
        data: { name: 'outer suite', nesting: 0, file, details: { error: { failureType: 'subtestsFailed' } } },
      },
      stacks
    ),
    null
  );
  // A failing todo does not fail the run, so it is not a failure to report.
  assert.equal(
    failureRecord({ type: 'test:fail', data: { name: 'later', nesting: 0, file, todo: 'pending' } }, stacks),
    null
  );
  assert.equal(failureRecord({ type: 'test:pass', data: { name: 'fine', nesting: 0, file } }, stacks), null);
  // Files run concurrently, so each file keeps its own ancestor stack.
  const other = join(process.cwd(), 'src', 'other.test.mjs');
  failureRecord({ type: 'test:start', data: { name: 'other suite', nesting: 0, file: other } }, stacks);
  assert.deepEqual(failureRecord({ type: 'test:fail', data: { name: 'inner case', nesting: 1, file } }, stacks), {
    file: relativeFile,
    name: 'outer suite > inner case',
  });
  // Without the runner's environment path nothing is recorded, so a direct
  // `node --test` run is unaffected.
  assert.equal(createFailureRecorder('')({ type: 'test:fail', data: { name: 'x', nesting: 0, file } }), undefined);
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

test('re-run classification separates flaky from failed and always states the exit policy', () => {
  const failing = { file: 'src/a.test.mjs', name: 'always fails' };
  const flaky = { file: 'src/b.test.mjs', name: 'load sensitive' };
  assert.deepEqual(classifyRerunOutcomes([failing, flaky]), { failed: [failing, flaky], flaky: [] });
  const outcome = classifyRerunOutcomes(
    [failing, flaky],
    [{ files: ['src/a.test.mjs', 'src/b.test.mjs'], failures: [failing] }]
  );
  assert.deepEqual(outcome, {
    failed: [failing],
    flaky: [{ ...flaky, passedOnAttempt: 1 }],
  });
  // A test that only breaks on a re-run is a failure, never silence.
  const regressed = { file: 'src/c.test.mjs', name: 'broke on rerun' };
  assert.deepEqual(
    classifyRerunOutcomes([failing], [{ files: ['src/a.test.mjs'], failures: [failing, regressed] }]).failed,
    [failing, { ...regressed, firstSeenOnRerun: 1 }]
  );
  // A test that passed once stays flaky even if a later attempt fails again.
  assert.deepEqual(
    classifyRerunOutcomes(
      [failing, flaky],
      [
        { files: ['src/a.test.mjs', 'src/b.test.mjs'], failures: [failing] },
        { files: ['src/a.test.mjs'], failures: [failing, flaky] },
      ]
    ).flaky,
    [{ ...flaky, passedOnAttempt: 1 }]
  );
  const report = formatFailureSummary({ ...outcome, rerunFailed: 2 });
  for (const line of report.trimEnd().split('\n')) assert.ok(line.startsWith(SUMMARY_TAG), line);
  assert.match(report, /1 failed, 1 flaky/);
  assert.match(report, /FAILED src\/a\.test\.mjs > always fails/);
  assert.match(report, /FLAKY src\/b\.test\.mjs > load sensitive \(failed, then passed on re-run 1\/2\)/);
  assert.match(report, /only names flaky tests; the first failure still fails the run/);
  assert.equal(formatFailureSummary({}), `${SUMMARY_TAG} 0 failed, 0 flaky (every failed test is named below)\n`);
  assert.match(policyLine(0), /every failure fails the run/);
  assert.match(USAGE, /--rerun-failed <n>/);
  assert.match(USAGE, /every failure still fails the run/);
  assert.match(USAGE, /--exclude-lane electron/);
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

test('discovery leaves out the tests that need a built core or cargo (scripts/rust-core), in every lane', async (t) => {
  const cwd = await fixture(t, {
    'scripts/rust-core/core-session.test.mjs': '',
    'scripts/rust-core/nested/lanes.slow.test.mjs': '',
    'scripts/rust-core-like/kept.test.mjs': '',
    'scripts/kept-test.mjs': '',
  });
  assert.deepEqual(await discoverTestFiles(cwd), ['scripts/kept-test.mjs', 'scripts/rust-core-like/kept.test.mjs']);
});

test('discovery accepts absent roots and empty workspaces', async (t) => {
  const empty = await fixture(t, {});
  assert.deepEqual(await discoverTestFiles(empty), []);
  const scriptsOnly = await fixture(t, { 'scripts/only-test.mjs': '' });
  assert.deepEqual(await discoverTestFiles(scriptsOnly), ['scripts/only-test.mjs']);
});

test('selection combines lane and OR substring filters without reordering inputs', () => {
  // (electron-lane selection is pinned in its own case above)
  const files = ['src/z.slow.test.mjs', 'scripts/b-test.mjs', 'src/a.live.test.mjs', 'src/c.test.mjs'];
  assert.deepEqual(selectTestFiles(files, parseArgs([])), ['scripts/b-test.mjs', 'src/c.test.mjs']);
  assert.deepEqual(selectTestFiles(files, parseArgs(['--lane=all'])), files);
  assert.deepEqual(selectTestFiles(files, parseArgs(['--lane=all', 'src/a', 'src/z'])), [
    'src/z.slow.test.mjs',
    'src/a.live.test.mjs',
  ]);
  assert.deepEqual(selectTestFiles(files, parseArgs(['--lane=slow', 'scripts', 'src/z'])), ['src/z.slow.test.mjs']);
  assert.deepEqual(selectTestFiles(files, parseArgs(['missing'])), []);
});

test('CLI listing uses its working directory, sorted lanes, filters, and an empty-success result', async (t) => {
  const cwd = await fixture(t, {
    'src/alpha.test.mjs': '',
    'src/beta.live.test.mjs': '',
    'src/omega.slow.test.mjs': '',
    'src/overlay.electron.test.mjs': '',
    'scripts/zeta-test.mjs': '',
  });
  const fast = runNode(cwd, [runnerPath, '--list']);
  assert.equal(fast.status, 0);
  // The default lane leaves the electron files to their own lane.
  assert.equal(fast.stdout, 'fast  scripts/zeta-test.mjs\nfast  src/alpha.test.mjs\n');
  assert.equal(fast.stderr, '');
  const withoutElectron = runNode(cwd, [runnerPath, '--lane=all', '--exclude-lane', 'electron', '--list']);
  assert.equal(withoutElectron.status, 0);
  assert.equal(
    withoutElectron.stdout,
    'fast  scripts/zeta-test.mjs\nfast  src/alpha.test.mjs\nlive  src/beta.live.test.mjs\nslow  src/omega.slow.test.mjs\n'
  );
  const electronOnly = runNode(cwd, [runnerPath, '--lane=electron', '--list']);
  assert.equal(electronOnly.status, 0);
  assert.equal(electronOnly.stdout, 'electron src/overlay.electron.test.mjs\n');
  const help = runNode(cwd, [runnerPath, '--help']);
  assert.equal(help.status, 0);
  assert.equal(help.stdout, `${USAGE}\n`);
  assert.equal(help.stderr, '');
  const all = runNode(cwd, [runnerPath, '--lane=all', '--list']);
  assert.equal(all.status, 0);
  assert.equal(
    all.stdout,
    'fast  scripts/zeta-test.mjs\nfast  src/alpha.test.mjs\nlive  src/beta.live.test.mjs\nslow  src/omega.slow.test.mjs\nelectron src/overlay.electron.test.mjs\n'
  );
  const filtered = runNode(cwd, [runnerPath, '--lane', 'all', '--list', 'omega', 'zeta']);
  assert.equal(filtered.status, 0);
  assert.equal(filtered.stdout, 'fast  scripts/zeta-test.mjs\nslow  src/omega.slow.test.mjs\n');
  const empty = runNode(cwd, [runnerPath, '--list', 'missing']);
  assert.equal(empty.status, 0);
  assert.equal(empty.stdout, '');
  assert.equal(empty.stderr, '');
});

test('--changed lists readers of deleted modules and runtime inputs only in the requested package and lane', async (t) => {
  const cwd = await fixture(t, {
    'src/catalog.mjs': [
      '// @test-input ./skills/skill-creator/SKILL.md',
      '// @test-input ./skills/skill-creator/references/',
    ].join('\n'),
    'src/skill.test.mjs': "import './catalog.mjs';",
    'src/skill.slow.test.mjs': "import './catalog.mjs';",
    'src/unrelated.test.mjs': "const base = new URL('./', import.meta.url);",
    'src/skills/skill-creator/SKILL.md': '# Skill',
    'src/skills/skill-creator/references/guide.md': '# Guide',
    'src/retired/guide.md': '# Unreferenced',
    'native/fixtures/connectors/accepted.json': '{}',
    'native/crates/protocol/capability.rs': '',
    'apps/relay/src/contract.mjs': '',
    'apps/desktop/src/connector-api.test.mjs': "import '../../relay/src/contract.mjs';",
    'apps/desktop/src/connector-coverage.test.mjs':
      "const rule = new URL('../../../native/crates/protocol/capability.rs', import.meta.url);",
    'apps/desktop/src/connector-destination.test.mjs': "import './replacement.mjs';",
    'apps/desktop/src/connector-directory.test.mjs': "import './former-module.mjs';",
    'apps/desktop/src/connector-dual.test.mjs': "import './connector.mjs';\nimport './replacement.mjs';",
    'apps/desktop/src/connector-fixtures.test.mjs': '// @test-input ../../../native/fixtures/connectors/',
    'apps/desktop/src/connector-style.test.mjs': "const css = new URL('./connectors.css', import.meta.url);",
    'apps/desktop/src/connectors.css': '',
    'apps/desktop/src/connector.test.mjs': "import './connector';",
    'apps/desktop/src/connector.mjs': '',
    'apps/desktop/src/connector.ts': '',
    'apps/desktop/src/former-module.mjs': 'export const previous = true;',
    'apps/desktop/src/unrelated.test.mjs': '// @test-input ../../../native/fixtures/connectors-other/',
  });
  const git = (...args) => {
    const result = spawnSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd, encoding: 'utf8' });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
  };
  git('init', '-q');
  git('add', '.');
  git('commit', '-qm', 'base');
  const clean = runNode(cwd, [runnerPath, '--changed', '--list']);
  assert.equal(clean.status, 0, clean.stderr);
  assert.equal(clean.stdout, '');
  assert.equal(clean.stderr, '--changed: no fast test file matching the filters reaches a changed file\n');
  await rm(join(cwd, 'src/skills/skill-creator/SKILL.md'));
  await writeFile(join(cwd, 'src/skills/skill-creator/references/a new guide.md'), '# Another guide');
  await rm(join(cwd, 'native/fixtures/connectors/accepted.json'));
  await writeFile(join(cwd, 'native/crates/protocol/capability.rs'), 'pub const CHANGED: bool = true;');
  await writeFile(join(cwd, 'apps/relay/src/contract.mjs'), 'export const changed = true;');
  await rm(join(cwd, 'apps/desktop/src/connectors.css'));
  await rm(join(cwd, 'apps/desktop/src/former-module.mjs'));
  await mkdir(join(cwd, 'apps/desktop/src/former-module.mjs'));
  git('mv', 'apps/desktop/src/connector.mjs', 'apps/desktop/src/replacement.mjs');

  const root = runNode(cwd, [runnerPath, '--changed', '--list']);
  assert.equal(root.status, 0, root.stderr);
  assert.equal(root.stdout, 'fast  src/skill.test.mjs\n');
  assert.match(root.stderr, /7 changed file\(s\) not accounted for by this selection:/);
  assert.match(root.stderr, / {2}apps\/desktop\/src\/connector\.mjs \(outside this package\)/);
  assert.match(root.stderr, / {2}apps\/relay\/src\/contract\.mjs \(outside this package\)/);
  assert.match(root.stderr, / {2}native\/crates\/protocol\/capability\.rs \(outside this package\)/);
  const slow = runNode(cwd, [runnerPath, '--changed', '--list', '--lane=slow']);
  assert.equal(slow.status, 0, slow.stderr);
  assert.equal(slow.stdout, 'slow  src/skill.slow.test.mjs\n');
  assert.match(slow.stderr, /7 changed file\(s\) not accounted for by this selection:/);

  const desktop = runNode(join(cwd, 'apps/desktop'), [runnerPath, '--changed', '--list']);
  assert.equal(desktop.status, 0, desktop.stderr);
  assert.equal(
    desktop.stdout,
    [
      'fast  src/connector-api.test.mjs',
      'fast  src/connector-coverage.test.mjs',
      'fast  src/connector-destination.test.mjs',
      'fast  src/connector-directory.test.mjs',
      'fast  src/connector-dual.test.mjs',
      'fast  src/connector-fixtures.test.mjs',
      'fast  src/connector-style.test.mjs',
      'fast  src/connector.test.mjs',
      '',
    ].join('\n')
  );
  assert.match(desktop.stderr, /2 changed file\(s\) not accounted for by this selection:/);
  assert.match(desktop.stderr, / {2}\.\.\/\.\.\/src\/skills\/skill-creator\/SKILL\.md \(outside this package\)/);
  assert.match(
    desktop.stderr,
    / {2}\.\.\/\.\.\/src\/skills\/skill-creator\/references\/a new guide\.md \(outside this package\)/
  );

  await rm(join(cwd, 'src/retired/guide.md'));
  const orphan = runNode(cwd, [runnerPath, '--changed', '--list', 'retired']);
  assert.equal(orphan.status, 0, orphan.stderr);
  assert.equal(orphan.stdout, '');
  assert.match(orphan.stderr, / {2}src\/retired\/guide\.md \(no test reaches it\)/);
  assert.match(orphan.stderr, / {2}src\/skills\/skill-creator\/SKILL\.md \(only reached by tests outside filters\)/);
  assert.match(orphan.stderr, / {2}native\/crates\/protocol\/capability\.rs \(outside this package\)/);
  const excluded = runNode(cwd, [runnerPath, '--changed', '--list', '--exclude-path', 'src/retired/', 'retired']);
  assert.equal(excluded.status, 0, excluded.stderr);
  assert.equal(excluded.stdout, '');
  assert.match(excluded.stderr, / {2}src\/retired\/guide\.md \(excluded by --exclude-path\)/);
});

test('--changed-since scopes to a ref or commit range without picking up unrelated tree edits', async (t) => {
  const cwd = await fixture(t, {
    'src/committed.mjs': 'export const committed = 1;\n',
    'src/dirty.mjs': 'export const dirty = 1;\n',
    'src/committed.test.mjs': "import './committed.mjs';\n",
    'src/dirty.test.mjs': "import './dirty.mjs';\n",
  });
  const git = (...args) => {
    const result = spawnSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd, encoding: 'utf8' });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
  };
  git('init', '-q');
  git('add', '.');
  git('commit', '-qm', 'base');
  await writeFile(join(cwd, 'src/committed.mjs'), 'export const committed = 2;\n');
  git('add', 'src/committed.mjs');
  git('commit', '-qm', 'second');
  await writeFile(join(cwd, 'src/dirty.mjs'), 'export const dirty = 2;\n');
  await writeFile(join(cwd, 'src/untracked.mjs'), 'export const untracked = 1;\n');

  assert.deepEqual(changedFiles(cwd), ['src/dirty.mjs', 'src/untracked.mjs']);
  assert.deepEqual(changedFiles(cwd, 'HEAD~1'), ['src/committed.mjs', 'src/dirty.mjs', 'src/untracked.mjs']);
  assert.deepEqual(changedFiles(cwd, 'HEAD~1..HEAD'), ['src/committed.mjs']);

  const range = runNode(cwd, [runnerPath, '--changed-since', 'HEAD~1..HEAD', '--list']);
  assert.equal(range.status, 0, range.stderr);
  assert.equal(range.stdout, 'fast  src/committed.test.mjs\n');
  assert.equal(range.stderr, '');

  const sinceBase = runNode(cwd, [runnerPath, '--changed-since=HEAD~1', '--list']);
  assert.equal(sinceBase.status, 0, sinceBase.stderr);
  assert.equal(sinceBase.stdout, 'fast  src/committed.test.mjs\nfast  src/dirty.test.mjs\n');
  assert.match(sinceBase.stderr, / {2}src\/untracked\.mjs \(no test reaches it\)/);
});

test('--changed-paths and --changed-paths-file ignore unrelated dirty files and resolve repo-relative paths', async (t) => {
  const cwd = await fixture(t, {
    'src/a.mjs': 'export const a = 1;\n',
    'src/b.mjs': 'export const b = 1;\n',
    'src/noise.mjs': 'export const noise = 1;\n',
    'src/a.test.mjs': "import './a.mjs';\n",
    'src/b.test.mjs': "import './b.mjs';\n",
    'src/noise.test.mjs': "import './noise.mjs';\n",
    'native/core/crates/demo/src/lib.rs': 'pub fn x() {}\n',
    'apps/desktop/src/ui.mjs': 'export const ui = 1;\n',
    'apps/desktop/src/ui.test.mjs': "import './ui.mjs';\n",
    'apps/desktop/src/removed.test.mjs': "import './removed.mjs';\n",
  });
  const git = (...args) => {
    const result = spawnSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd, encoding: 'utf8' });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
  };
  git('init', '-q');
  git('add', '.');
  git('commit', '-qm', 'base');
  // Dirty the working tree with unrelated edits and an untracked file.
  await writeFile(join(cwd, 'src/noise.mjs'), 'export const noise = 2;\n');
  await writeFile(join(cwd, 'src/untracked.mjs'), 'export const u = 1;\n');

  const single = runNode(cwd, [runnerPath, '--changed-paths', 'src/a.mjs', '--list']);
  assert.equal(single.status, 0, single.stderr);
  assert.equal(single.stdout, 'fast  src/a.test.mjs\n');
  assert.equal(single.stderr, '');

  const comma = runNode(cwd, [runnerPath, '--changed-paths=src/a.mjs,src/b.mjs', '--list']);
  assert.equal(comma.status, 0, comma.stderr);
  assert.equal(comma.stdout, 'fast  src/a.test.mjs\nfast  src/b.test.mjs\n');
  assert.equal(comma.stderr, '');

  const pathsFile = join(cwd, 'changed.txt');
  await writeFile(pathsFile, 'src/a.mjs\n\nsrc/b.mjs\n');
  assert.deepEqual(readChangedPathsFile('changed.txt', cwd), ['src/a.mjs', 'src/b.mjs']);
  const fromAt = runNode(cwd, [runnerPath, '--changed-paths', `@${pathsFile}`, '--list']);
  assert.equal(fromAt.status, 0, fromAt.stderr);
  assert.equal(fromAt.stdout, 'fast  src/a.test.mjs\nfast  src/b.test.mjs\n');

  const nulFile = join(cwd, 'changed.nul');
  await writeFile(
    nulFile,
    'apps/desktop/src/ui.mjs\0apps/desktop/src/removed.mjs\0native/core/crates/demo/src/lib.rs\0'
  );
  const desktopCwd = join(cwd, 'apps/desktop');
  assert.deepEqual(
    normalizeChangedPaths(
      [
        'apps/desktop/src/ui.mjs',
        'apps/desktop/src/removed.mjs',
        'native/core/crates/demo/src/lib.rs',
        join(desktopCwd, 'src/ui.mjs'),
      ],
      desktopCwd
    ),
    ['../../native/core/crates/demo/src/lib.rs', 'src/removed.mjs', 'src/ui.mjs']
  );
  const desktopFromFile = runNode(desktopCwd, [runnerPath, '--changed-paths-file', nulFile, '--list']);
  assert.equal(desktopFromFile.status, 0, desktopFromFile.stderr);
  assert.equal(desktopFromFile.stdout, 'fast  src/removed.test.mjs\nfast  src/ui.test.mjs\n');
  assert.match(desktopFromFile.stderr, /1 changed file\(s\) not accounted for by this selection:/);
  assert.match(
    desktopFromFile.stderr,
    / {2}\.\.\/\.\.\/native\/core\/crates\/demo\/src\/lib\.rs \(outside this package\)/
  );
});

test('unaccounted changed paths report why and exit code reflects only test results', async (t) => {
  const cwd = await fixture(t, {
    'native/core/crates/demo/src/lib.rs': 'pub fn x() {}\n',
    'src/orphan.md': '# Orphan\n',
    'src/slow-only.mjs': 'export const s = 1;\n',
    'src/slow-only.slow.test.mjs': "import './slow-only.mjs';\n",
    'src/pass.mjs': 'export const ok = true;\n',
    'src/pass.test.mjs': `
      import assert from 'node:assert/strict';
      import test from 'node:test';
      import { ok } from './pass.mjs';
      test('passes', () => assert.equal(ok, true));
    `,
    'src/fail.mjs': 'export const ok = false;\n',
    'src/fail.test.mjs': `
      import assert from 'node:assert/strict';
      import test from 'node:test';
      import { ok } from './fail.mjs';
      test('fails', () => assert.equal(ok, true));
    `,
  });

  // Rust-only, orphan, and slow-only changes on the fast lane: all listed with why, exit 0.
  const noneReached = runNode(cwd, [
    runnerPath,
    '--changed-paths',
    'native/core/crates/demo/src/lib.rs',
    '--changed-paths',
    'src/orphan.md',
    '--changed-paths',
    'src/slow-only.mjs',
  ]);
  assert.equal(noneReached.status, 0, noneReached.stderr);
  assert.match(noneReached.stderr, /3 changed file\(s\) not accounted for by this selection:/);
  assert.match(noneReached.stderr, / {2}native\/core\/crates\/demo\/src\/lib\.rs \(outside this package\)/);
  assert.match(noneReached.stderr, / {2}src\/orphan\.md \(no test reaches it\)/);
  assert.match(noneReached.stderr, / {2}src\/slow-only\.mjs \(only reached in slow lane\)/);
  assert.match(noneReached.stderr, /--changed: no fast test file matching the filters reaches a changed file/);

  // Passing test alongside an unaccounted path: lists the path, exits 0.
  const passing = runLogged(t, cwd, ['--changed-paths', 'src/pass.mjs,native/core/crates/demo/src/lib.rs']);
  assert.equal(passing.status, 0, passing.stderr);
  assert.match(passing.stderr, / {2}native\/core\/crates\/demo\/src\/lib\.rs \(outside this package\)/);
  assert.match(passing.stdout, /pass 1\b/);

  // Failing test alongside an unaccounted path: lists the path, exits 1 from the test failure.
  const failing = runLogged(t, cwd, ['--changed-paths', 'src/fail.mjs,native/core/crates/demo/src/lib.rs']);
  assert.equal(failing.status, 1, failing.stderr);
  assert.match(failing.stderr, / {2}native\/core\/crates\/demo\/src\/lib\.rs \(outside this package\)/);
  assert.match(failing.stdout, /FAILED src\/fail\.test\.mjs > fails/);
});

test('a changed --import preload or its transitive dependency selects every test of the lane', async (t) => {
  const cwd = await fixture(t, {
    'scripts/bounded-assert.mjs': 'export function install() {}\n',
    'scripts/test-env.mjs': "import { install } from './bounded-assert.mjs';\ninstall();\n",
    'scripts/test-tsx.mjs': 'export const loaded = true;\n',
    'src/alpha.test.mjs': "import test from 'node:test';\ntest('alpha', () => {});\n",
    'src/beta.test.mjs': "import test from 'node:test';\ntest('beta', () => {});\n",
    'src/gamma.slow.test.mjs': "import test from 'node:test';\ntest('gamma', () => {});\n",
    'native/core/crates/demo/src/lib.rs': 'pub fn x() {}\n',
  });
  assert.deepEqual(
    extractImportPreloads(
      ['--import', './scripts/test-env.mjs', '--import=./scripts/test-tsx.mjs', '--import', 'tsx', '--expose-gc'],
      cwd
    ),
    ['scripts/test-env.mjs', 'scripts/test-tsx.mjs']
  );

  // Direct preload edit selects every fast test, not slow tests, with nothing unaccounted.
  const direct = runNode(cwd, [
    runnerPath,
    '--import',
    './scripts/test-env.mjs',
    '--import=./scripts/test-tsx.mjs',
    '--changed-paths',
    'scripts/test-env.mjs',
    '--list',
  ]);
  assert.equal(direct.status, 0, direct.stderr);
  assert.equal(direct.stdout, 'fast  src/alpha.test.mjs\nfast  src/beta.test.mjs\n');
  assert.match(
    direct.stderr,
    /--import preload scripts\/test-env\.mjs reaches a changed file; selecting all 2 fast test file\(s\)/
  );
  assert.doesNotMatch(direct.stderr, /not accounted for/);

  // Transitive dependency of a preload (like bounded-assert.mjs) also selects every test of the lane,
  // while unrelated unaccounted paths are still reported.
  const transitive = runNode(cwd, [
    runnerPath,
    '--import',
    './scripts/test-env.mjs',
    '--changed-paths',
    'scripts/bounded-assert.mjs,native/core/crates/demo/src/lib.rs',
    '--list',
  ]);
  assert.equal(transitive.status, 0, transitive.stderr);
  assert.equal(transitive.stdout, 'fast  src/alpha.test.mjs\nfast  src/beta.test.mjs\n');
  assert.match(transitive.stderr, /--import preload scripts\/test-env\.mjs reaches a changed file/);
  assert.match(transitive.stderr, / {2}native\/core\/crates\/demo\/src\/lib\.rs \(outside this package\)/);

  // Slow lane selects every slow test when a preload changes.
  const slowLane = runNode(cwd, [
    runnerPath,
    '--import',
    pathToFileURL(join(cwd, 'scripts/test-tsx.mjs')).href,
    '--lane=slow',
    '--changed-paths',
    'scripts/test-tsx.mjs',
    '--list',
  ]);
  assert.equal(slowLane.status, 0, slowLane.stderr);
  assert.equal(slowLane.stdout, 'slow  src/gamma.slow.test.mjs\n');
  assert.doesNotMatch(slowLane.stderr, /not accounted for/);

  // A lane with no tests cannot account for a preload change and reports the lanes that do.
  const emptyLane = runNode(cwd, [
    runnerPath,
    '--import',
    './scripts/test-env.mjs',
    '--lane=live',
    '--changed-paths',
    'scripts/bounded-assert.mjs',
    '--list',
  ]);
  assert.equal(emptyLane.status, 0, emptyLane.stderr);
  assert.equal(emptyLane.stdout, '');
  assert.match(emptyLane.stderr, / {2}scripts\/bounded-assert\.mjs \(only reached in fast\/slow lane\)/);
});

test('--changed-paths keeps both candidates when a bare path is ambiguous between package and repo root', async (t) => {
  const cwd = await fixture(t, {
    'package.json': '{"name":"root"}\n',
    'scripts/lib/stale-temp.mjs': 'export function prune() {}\n',
    'apps/desktop/package.json': '{"name":"desktop"}\n',
    'apps/desktop/scripts/test-env.mjs': [
      "import { prune } from '../../../scripts/lib/stale-temp.mjs';",
      "const rootPkg = new URL('../../../package.json', import.meta.url);",
      'export { prune, rootPkg };',
      '',
    ].join('\n'),
    'apps/desktop/src/pkg.test.mjs': "const localPkg = new URL('../package.json', import.meta.url);\n",
    'apps/desktop/src/other.test.mjs': "import test from 'node:test';\ntest('other', () => {});\n",
  });
  const git = (...args) => {
    const result = spawnSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd, encoding: 'utf8' });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
  };
  git('init', '-q');
  git('add', '.');
  git('commit', '-qm', 'base');

  const desktopCwd = join(cwd, 'apps/desktop');
  assert.deepEqual(normalizeChangedPaths(['package.json'], desktopCwd), ['../../package.json', 'package.json']);
  assert.deepEqual(normalizeChangedPaths(['./package.json'], desktopCwd), ['package.json']);

  // Bare `package.json` keeps both candidates, so the preload's root package.json edge selects every fast test.
  const ambiguousLive = runNode(desktopCwd, [
    runnerPath,
    '--import',
    './scripts/test-env.mjs',
    '--changed-paths',
    'package.json',
    '--list',
  ]);
  assert.equal(ambiguousLive.status, 0, ambiguousLive.stderr);
  assert.equal(ambiguousLive.stdout, 'fast  src/other.test.mjs\nfast  src/pkg.test.mjs\n');
  assert.match(ambiguousLive.stderr, /--import preload scripts\/test-env\.mjs reaches a changed file/);
  assert.doesNotMatch(ambiguousLive.stderr, /not accounted for/);

  // Explicit `./package.json` stays scoped to the package file.
  const localOnly = runNode(desktopCwd, [
    runnerPath,
    '--import',
    './scripts/test-env.mjs',
    '--changed-paths',
    './package.json',
    '--list',
  ]);
  assert.equal(localOnly.status, 0, localOnly.stderr);
  assert.equal(localOnly.stdout, 'fast  src/pkg.test.mjs\n');

  // A deleted root file under a shared top-level directory (`scripts/`) also keeps both candidates.
  await rm(join(cwd, 'scripts/lib/stale-temp.mjs'));
  assert.deepEqual(normalizeChangedPaths(['scripts/lib/stale-temp.mjs'], desktopCwd), [
    '../../scripts/lib/stale-temp.mjs',
    'scripts/lib/stale-temp.mjs',
  ]);
  const ambiguousDeleted = runNode(desktopCwd, [
    runnerPath,
    '--import',
    './scripts/test-env.mjs',
    '--changed-paths',
    'scripts/lib/stale-temp.mjs',
    '--list',
  ]);
  assert.equal(ambiguousDeleted.status, 0, ambiguousDeleted.stderr);
  assert.equal(ambiguousDeleted.stdout, 'fast  src/other.test.mjs\nfast  src/pkg.test.mjs\n');
  assert.match(ambiguousDeleted.stderr, /--import preload scripts\/test-env\.mjs reaches a changed file/);
});

test('--changed-paths expands a directory to the files under it', async (t) => {
  const cwd = await fixture(t, {
    'src/feature/a.mjs': 'export const a = 1;\n',
    'src/feature/nested/b.mjs': 'export const b = 2;\n',
    'src/feature/unreached.txt': 'note\n',
    'src/feature/node_modules/pkg/index.mjs': 'export const dep = 1;\n',
    'src/a.test.mjs': "import './feature/a.mjs';\n",
    'src/b.test.mjs': "import './feature/nested/b.mjs';\n",
    'src/unrelated.test.mjs': "import test from 'node:test';\ntest('unrelated', () => {});\n",
  });

  assert.deepEqual(normalizeChangedPaths(['src/feature'], cwd), [
    'src/feature/a.mjs',
    'src/feature/nested/b.mjs',
    'src/feature/unreached.txt',
  ]);
  assert.deepEqual(normalizeChangedPaths(['src/feature/'], cwd), [
    'src/feature/a.mjs',
    'src/feature/nested/b.mjs',
    'src/feature/unreached.txt',
  ]);

  const byDir = runNode(cwd, [runnerPath, '--changed-paths', 'src/feature', '--list']);
  assert.equal(byDir.status, 0, byDir.stderr);
  assert.equal(byDir.stdout, 'fast  src/a.test.mjs\nfast  src/b.test.mjs\n');
  assert.match(byDir.stderr, /1 changed file\(s\) not accounted for by this selection:/);
  assert.match(byDir.stderr, / {2}src\/feature\/unreached\.txt \(no test reaches it\)/);
  assert.doesNotMatch(byDir.stderr, / {2}src\/feature \(/);
});

test('CLI argument and empty-selection errors retain their messages, streams, and exit status', async (t) => {
  const cwd = await fixture(t, {});
  const empty = runNode(cwd, [runnerPath]);
  assert.equal(empty.status, 1);
  assert.equal(empty.stdout, '');
  assert.equal(empty.stderr, 'no fast test files match (everything)\n');
  const filtered = runNode(cwd, [runnerPath, '--lane=slow', 'missing']);
  assert.equal(filtered.status, 1);
  assert.equal(filtered.stdout, '');
  assert.equal(filtered.stderr, 'no slow test files match missing\n');
  const invalid = runNode(cwd, [runnerPath, '--lane=nightly', '--list']);
  assert.equal(invalid.status, 1);
  assert.equal(invalid.stdout, '');
  assert.match(invalid.stderr, /unknown lane "nightly" \(fast\|slow\|live\|electron\|all\)/);
  const invalidRerun = runNode(cwd, [runnerPath, '--rerun-failed=x']);
  assert.equal(invalidRerun.status, 1);
  assert.equal(invalidRerun.stdout, '');
  assert.match(invalidRerun.stderr, /--rerun-failed requires a non-negative integer \(got "x"\)/);
});

test('CLI spawn preserves exact flags, reporters, selected paths, stdio, and child exit mapping', async (t) => {
  const cwd = await fixture(t, {
    'scripts/fast-test.mjs': '',
    'src/omega.slow.test.mjs': '',
  });
  const probe = `
    import * as childProcess from 'node:child_process';
    import { EventEmitter } from 'node:events';
    import { Readable } from 'node:stream';
    import { mock } from 'node:test';
    const { runnerPath, runnerUrl, code, signal } = JSON.parse(process.argv[1]);
    // Only spawn is faked; the runner's imports keep every other export.
    const { default: _default, ...realExports } = childProcess;
    mock.module('node:child_process', {
      namedExports: {
        ...realExports,
        spawn(executable, args, options) {
          // The runner's leftover-process probe finds nothing here.
          if (executable !== process.execPath) {
            const helper = Object.assign(new EventEmitter(), { stdout: Readable.from([]) });
            helper.stdout.on('end', () => helper.emit('close', 0, null));
            return helper;
          }
          return {
            on(event, listener) {
              if (event !== 'exit') return;
              const summary = {
                executable,
                args,
                stdio: options.stdio,
                inheritsEnvironment: Object.keys(process.env).every(
                  (key) =>
                    ${JSON.stringify(['MIXDOG_TEST_FAILURE_RECORDS', 'MIXDOG_TEST_BROWSER_POOL', 'MIXDOG_TEST_DURATIONS', 'MIXDOG_TEST_BUNDLE_CACHE_DIR', ...Object.keys(testIsolationEnv('scratch'))])}.includes(key) ||
                    options.env[key] === process.env[key]
                ),
                dataDir: options.env.MIXDOG_DATA_DIR,
                failureRecords: options.env.MIXDOG_TEST_FAILURE_RECORDS,
                scratch: [options.env.TEMP, options.env.TMP, options.env.TMPDIR],
                event,
              };
              process.stdout.write(JSON.stringify(summary) + '\\n');
              listener(code, signal);
            }
          };
        }
      }
    });
    process.argv = [
      process.execPath, runnerPath, '--lane=slow',
      '--import', 'setup.mjs', '--test-only', 'src/omega'
    ];
    await import(runnerUrl);
  `;
  for (const [code, signal, expectedStatus] of [
    [0, null, 0],
    [7, null, 7],
    [null, 'SIGTERM', 1],
    [null, null, 0],
  ]) {
    const result = runNode(cwd, [
      '--experimental-test-module-mocks',
      '--input-type=module',
      '--eval',
      probe,
      JSON.stringify({ runnerPath, runnerUrl: runnerUrl.href, code, signal }),
    ]);
    assert.equal(result.status, expectedStatus, result.stderr);
    // The run ends with the failure summary block, so the probe line is first.
    const invocation = JSON.parse(result.stdout.split('\n')[0]);
    const summaryLine = result.stdout.trimEnd().split('\n').at(-1);
    if (expectedStatus === 0) {
      assert.equal(summaryLine, `${SUMMARY_TAG} 0 failed, 0 flaky (every failed test is named below)`);
    } else {
      // A non-zero exit with no recorded failure is reported, never summarized as clean.
      assert.ok(summaryLine.startsWith(`${SUMMARY_TAG} RUN FAILED: exit code `), summaryLine);
    }
    const logPath = /^Full test log: (.+)$/m.exec(result.stderr)?.[1];
    assert.ok(logPath?.startsWith(join(tmpdir(), 'mixdog-test-output-')));
    assert.ok(logPath.endsWith('full.log'));
    t.after(() => rm(dirname(logPath), { recursive: true, force: true }));
    const { failureRecords, scratch, dataDir, ...invariant } = invocation;
    // Every temp variable names the same private per-run root.
    assert.ok(scratch[0].startsWith(join(await realpath(tmpdir()), 'mixdog-test-scratch-')), scratch[0]);
    assert.deepEqual(scratch, [scratch[0], scratch[0], scratch[0]]);
    // Tests never write the signed-in app's data: it lives under the scratch root.
    assert.equal(dataDir, join(scratch[0], 'data'));
    assert.deepEqual(invariant, {
      executable: process.execPath,
      args: [
        '--import',
        'setup.mjs',
        '--test-only',
        '--experimental-test-module-mocks',
        '--test',
        '--test-force-exit',
        '--test-timeout=600000',
        `--import=${spawnLedgerUrl}`,
        `--test-reporter=${summaryReporterUrl}`,
        '--test-reporter-destination=stdout',
        '--test-reporter=spec',
        `--test-reporter-destination=${logPath}`,
        'src/omega.slow.test.mjs',
      ],
      stdio: 'inherit',
      inheritsEnvironment: true,
      event: 'exit',
    });
    // Failure records stay off the command line, which is already budgeted.
    assert.ok(failureRecords.startsWith(join(tmpdir(), 'mixdog-test-failures-')), failureRecords);
    assert.ok(failureRecords.endsWith('batch-1.jsonl'), failureRecords);
    assert.ok(!invocation.args.some((arg) => arg.includes('mixdog-test-failures-')));
    // The run removes its private temp root when it ends.
    assert.equal(existsSync(scratch[0]), false);
  }
});

test('a file declaring @test-exclusive runs alone, after the others ran side by side', async (t) => {
  const cwd = await fixture(t, {
    'src/a.slow.test.mjs': '',
    'src/b.slow.test.mjs': '',
    'src/e.slow.test.mjs': '// @test-exclusive: fixture\n',
    'src/f.slow.test.mjs': '// @test-exclusive: fixture\n',
  });
  const probe = `
    import * as childProcess from 'node:child_process';
    import { EventEmitter } from 'node:events';
    import { writeFileSync } from 'node:fs';
    import { Readable } from 'node:stream';
    import { mock } from 'node:test';
    const { runnerPath, runnerUrl } = JSON.parse(process.argv[1]);
    const { default: _default, ...realExports } = childProcess;
    let running = 0;
    mock.module('node:child_process', {
      namedExports: {
        ...realExports,
        spawn(executable, args) {
          if (executable !== process.execPath) {
            const helper = Object.assign(new EventEmitter(), { stdout: Readable.from([]) });
            helper.stdout.on('end', () => helper.emit('close', 0, null));
            return helper;
          }
          // Node's reporter would write the batch log the runner merges.
          const log = args.findLast((arg) => arg.startsWith('--test-reporter-destination='));
          writeFileSync(log.slice('--test-reporter-destination='.length), '');
          process.stdout.write(JSON.stringify({
            files: args.filter((arg) => arg.endsWith('.test.mjs')),
            concurrency: args.filter((arg) => arg.startsWith('--test-concurrency')),
            besideOthers: running,
          }) + '\\n');
          running += 1;
          return {
            on(event, listener) {
              if (event === 'exit') setImmediate(() => { running -= 1; listener(0, null); });
            }
          };
        }
      }
    });
    process.argv = [process.execPath, runnerPath, '--lane=slow'];
    await import(runnerUrl);
  `;
  const result = runNode(cwd, [
    '--experimental-test-module-mocks',
    '--input-type=module',
    '--eval',
    probe,
    JSON.stringify({ runnerPath, runnerUrl: runnerUrl.href }),
  ]);
  assert.equal(result.status, 0, result.stderr);
  const logPath = /^Full test log: (.+)$/m.exec(result.stderr)?.[1];
  if (logPath) t.after(() => rm(dirname(logPath), { recursive: true, force: true }));
  const spawned = result.stdout
    .split('\n')
    .filter((line) => line.startsWith('{'))
    .map((line) => JSON.parse(line));
  assert.deepEqual(spawned, [
    { files: ['src/a.slow.test.mjs', 'src/b.slow.test.mjs'], concurrency: [], besideOthers: 0 },
    { files: ['src/e.slow.test.mjs', 'src/f.slow.test.mjs'], concurrency: ['--test-concurrency=1'], besideOthers: 0 },
  ]);
});

test('CLI executes selected tests with forwarded imports and name filters, reporting success', async (t) => {
  const cwd = await fixture(t, {
    'setup.mjs': 'globalThis.fromRunnerImport = true;',
    'src/pass.test.mjs': `
      import assert from 'node:assert/strict';
      import test from 'node:test';
      test('chosen', () => {
        console.error('fixture warning is preserved');
        assert.equal(globalThis.fromRunnerImport, true);
      });
      test('chosen skipped', { skip: 'requires a tool the fixture host lacks' }, () => {});
      test('ignored', () => assert.fail('name filter was not forwarded'));
    `,
  });
  const pass = runNode(cwd, [
    runnerPath,
    '--import',
    pathToFileURL(join(cwd, 'setup.mjs')).href,
    '--test-name-pattern=chosen',
    'src/pass.test.mjs',
  ]);
  assert.equal(pass.status, 0, pass.stderr);
  assert.doesNotMatch(pass.stdout, /✔ chosen \(/);
  assert.match(pass.stdout, /chosen skipped.*requires a tool the fixture host lacks/);
  assert.match(pass.stdout, /fixture warning is preserved/);
  assert.match(pass.stdout, /fail 0/);
  assert.match(pass.stdout, /skipped 1/);
  assert.match(pass.stdout, /slowest files \(1 files,/);
  assert.match(pass.stdout, /src\/pass\.test\.mjs/);
  const fullLogPath = /^Full test log: (.+)$/m.exec(pass.stderr)?.[1];
  assert.ok(fullLogPath?.startsWith(join(tmpdir(), 'mixdog-test-output-')));
  t.after(() => rm(dirname(fullLogPath), { recursive: true, force: true }));
  // A green run does not keep its output.
  assert.equal(existsSync(dirname(fullLogPath)), false);
  assert.doesNotMatch(pass.stderr, /MaxListenersExceededWarning/);
  // A clean run still ends with the summary block, so its absence is a signal.
  assert.equal(
    pass.stdout.trimEnd().split('\n').at(-1),
    `${SUMMARY_TAG} 0 failed, 0 flaky (every failed test is named below)`
  );
});

test('CLI fails a name pattern that matches no test, and runs the file one of whose tests it matches', async (t) => {
  const cwd = await fixture(t, {
    'src/one.test.mjs': "import test from 'node:test';\ntest('one case', () => {});\n",
    'src/two.test.mjs': "import test from 'node:test';\ntest('two case', () => {});\n",
  });
  const files = ['src/one.test.mjs', 'src/two.test.mjs'];
  const none = runNode(cwd, [runnerPath, ...files, '--test-name-pattern', 'no such case']);
  t.after(() => rm(dirname(/^Full test log: (.+)$/m.exec(none.stderr)[1]), { recursive: true, force: true }));
  assert.equal(none.status, 1);
  assert.match(none.stderr, /--test-name-pattern matches no test/);
  const one = runNode(cwd, [runnerPath, ...files, '--test-name-pattern', 'one case']);
  assert.equal(one.status, 0, one.stdout + one.stderr);
});

test('CLI keeps the time of a file only from a run of all its tests', async (t) => {
  const cwd = await fixture(t, {
    'node_modules/placeholder': '',
    'src/one.slow.test.mjs':
      "import test from 'node:test';\ntest('one case', () => {});\ntest('other case', () => {});\n",
  });
  const store = join(cwd, 'node_modules/.cache/mixdog-test-durations.json');
  const args = [runnerPath, '--lane=slow', 'src/one.slow.test.mjs'];
  const part = runNode(cwd, [...args, '--test-name-pattern=one case']);
  assert.equal(part.status, 0, part.stdout + part.stderr);
  assert.equal(existsSync(store), false);
  const whole = runNode(cwd, args);
  assert.equal(whole.status, 0, whole.stdout + whole.stderr);
  assert.deepEqual(Object.keys(JSON.parse(await readFile(store, 'utf8'))), ['src/one.slow.test.mjs']);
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

test('test processes see the same scratch path even when the system temp directory is aliased', async (t) => {
  const cwd = await fixture(t, {
    'src/scratch.test.mjs': `
      import assert from 'node:assert/strict';
      import { realpathSync } from 'node:fs';
      import { tmpdir } from 'node:os';
      import test from 'node:test';
      test('scratch is already resolved', () => assert.equal(tmpdir(), realpathSync(tmpdir())));
    `,
  });
  const target = join(cwd, 'temp');
  const alias = join(cwd, 'temp-alias');
  await mkdir(target);
  await symlink(target, alias, 'junction');
  const result = runNode(cwd, [runnerPath, 'src/scratch.test.mjs'], { TEMP: alias, TMP: alias, TMPDIR: alias });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.match(result.stdout, /pass 1\b/);
});

test('an import error fails the file without a misleading pending top-level await diagnostic', async (t) => {
  const cwd = await fixture(t, { 'src/broken.test.mjs': "import './missing.mjs';\n" });
  const result = runNode(cwd, [runnerPath, 'src/broken.test.mjs']);
  const logPath = /^Full test log: (.+)$/m.exec(result.stderr)[1];
  t.after(() => rm(dirname(logPath), { recursive: true, force: true }));
  assert.equal(result.status, 1);
  assert.match(result.stdout, /ERR_MODULE_NOT_FOUND.*missing\.mjs/);
  assert.doesNotMatch(result.stdout + result.stderr, /force-exited before the file's top-level evaluation completed/);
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

function viaNodeTest(cwd, file) {
  const env = { ...process.env };
  delete env.NODE_TEST_CONTEXT;
  const result = spawnSync(process.execPath, ['--test', '--test-force-exit', '--import', spawnLedgerUrl, file], {
    cwd,
    env,
    encoding: 'utf8',
    timeout: 20_000,
  });
  assert.ifError(result.error);
  return result;
}

test('force-exit delivers buffered results through the last skip', async (t) => {
  const cwd = await fixture(t, {
    'buffered.test.mjs': `
      import test from 'node:test';
      test('first case', () => {
        process.stdout.cork();
        process.stdout.once('unpipe', () => setImmediate(() => process.stdout.uncork()));
      });
      test('last case', { skip: 'Windows only' }, () => {});
    `,
  });
  const run = viaNodeTest(cwd, 'buffered.test.mjs');
  assert.equal(run.status, 0, run.stdout + run.stderr);
  assert.match(run.stdout, /tests 2\b/);
  assert.match(run.stdout, /last case.*Windows only/);
  assert.match(run.stdout, /skipped 1\b/);
});

test('the force-exit guard leaves CommonJS entries unobserved', async (t) => {
  const cwd = await fixture(t, {
    'package.json': '{"type":"commonjs"}',
    // Re-importing a CommonJS entry would run it twice and make
    // require.main !== module, so a main-guarded file would lose its tests.
    'cjs-main.test.cjs': cjsEntry,
    'cjs-scope.test.js': cjsEntry,
  });
  for (const file of ['cjs-main.test.cjs', 'cjs-scope.test.js']) {
    const run = viaNodeTest(cwd, file);
    assert.equal(run.status, 0, `${file}\n${run.stdout}${run.stderr}`);
    assert.match(run.stdout, /pass 1\b/, file);
  }
});

test('the force-exit guard observes a .js entry whose package scope is type module', async (t) => {
  const cwd = await fixture(t, {
    'package.json': '{"type":"commonjs"}',
    'esm/package.json': '{"type":"module"}',
    'esm/module-scope.test.js': `
      import assert from 'node:assert/strict';
      import test from 'node:test';
      test('early', () => {});
      await new Promise((resolve) => setTimeout(resolve, 60_000));
      test('late', () => assert.fail('late'));
    `,
  });
  const esmScope = viaNodeTest(cwd, 'esm/module-scope.test.js');
  assert.equal(esmScope.status, 1, esmScope.stdout);
  assert.match(esmScope.stdout + esmScope.stderr, /force-exited before the file's top-level evaluation completed/);
});

test('the force-exit guard never replaces an exit code a file already set', async (t) => {
  const cwd = await fixture(t, {
    'exit7.mjs': `
      setTimeout(() => process.exit(7), 50);
      await new Promise((resolve) => setTimeout(resolve, 5000));
    `,
    'exit-code-then-exit.mjs': `
      setTimeout(() => { process.exitCode = 7; process.exit(); }, 50);
      await new Promise((resolve) => setTimeout(resolve, 5000));
    `,
  });
  for (const file of ['exit7.mjs', 'exit-code-then-exit.mjs']) {
    const env = { ...process.env, NODE_TEST_CONTEXT: 'child-v8' };
    delete env.MIXDOG_TEST_CONCURRENCY;
    const run = spawnSync(process.execPath, ['--test-force-exit', '--import', spawnLedgerUrl, file], {
      cwd,
      env,
      encoding: 'utf8',
      timeout: 10_000,
    });
    assert.ifError(run.error);
    assert.equal(run.status, 7, `${file}\n${run.stdout}${run.stderr}`);
  }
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

const flakySource = `
  import assert from 'node:assert/strict';
  import { existsSync, writeFileSync } from 'node:fs';
  import test from 'node:test';
  const marker = new URL('./attempt.marker', import.meta.url);
  test('load sensitive', () => {
    const firstAttempt = !existsSync(marker);
    writeFileSync(marker, 'seen');
    assert.equal(firstAttempt, false, 'first attempt fails, later attempts pass');
  });
`;

const brokenSource = `
  import test from 'node:test';
  test('always fails', () => { throw new Error('deterministic failure'); });
`;

function runLogged(t, cwd, args) {
  const result = runNode(cwd, [runnerPath, ...args]);
  const directory = dirname(/^Full test log: (.+)$/m.exec(result.stderr)[1]);
  t.after(() => rm(directory, { recursive: true, force: true }));
  return result;
}

test('--rerun-failed names a flaky test in its own category and keeps the first failure as the exit status', async (t) => {
  const cwd = await fixture(t, { 'src/flaky.test.mjs': flakySource });
  const diagnosed = runLogged(t, cwd, ['--rerun-failed', '2', 'src/flaky.test.mjs']);
  assert.equal(diagnosed.status, 1, 'a passing re-run does not erase the first failure');
  assert.match(diagnosed.stdout, /0 failed, 1 flaky/);
  assert.match(diagnosed.stdout, /FLAKY src\/flaky\.test\.mjs > load sensitive \(failed, then passed on re-run 1\/2\)/);
  assert.match(diagnosed.stdout, /the first failure still fails the run/);
  assert.doesNotMatch(diagnosed.stdout, /FAILED src\/flaky/);
  assert.match(diagnosed.stderr, /Re-running 1 failed file\(s\): attempt 1\/2/);
});

test('--rerun-failed keeps failing the run for a test that fails every re-run and names the flaky one separately', async (t) => {
  const cwd = await fixture(t, { 'src/flaky.test.mjs': flakySource, 'src/broken.test.mjs': brokenSource });
  const mixed = runLogged(t, cwd, ['--rerun-failed', '2']);
  assert.equal(mixed.status, 1);
  const summary = mixed.stdout.trimEnd().split('\n').slice(-4);
  assert.deepEqual(summary, [
    `${SUMMARY_TAG} 1 failed, 1 flaky (every failed test is named below)`,
    `${SUMMARY_TAG} FAILED src/broken.test.mjs > always fails`,
    `${SUMMARY_TAG} FLAKY src/flaky.test.mjs > load sensitive (failed, then passed on re-run 1/2)`,
    `${SUMMARY_TAG} ${policyLine(2)}`,
  ]);
  assert.match(mixed.stderr, /Re-running 2 failed file\(s\): attempt 1\/2/);
  assert.match(mixed.stderr, /Re-running 1 failed file\(s\): attempt 2\/2/);
});
test('explicit Node runs preserve imports, nested failures, skip/todo reasons and the full log', async (t) => {
  const cwd = await fixture(t, {
    'setup.mjs': 'globalThis.directImport = true;',
    'isolated.mjs': `
      import assert from 'node:assert/strict';
      import test from 'node:test';
      test('ordinary success', () => assert.equal(globalThis.directImport, true));
      test('not installed', { skip: 'missing dependency' }, () => {});
      test('future work', { todo: 'pending support' }, () => {});
      test('parent', async (t) => {
        await t.test('nested failure', () => {
          console.warn('warning stays visible');
          assert.equal(1, 2, 'independent failure detail');
        });
      });
    `,
  });
  const directPath = fileURLToPath(new URL('./test-direct.mjs', import.meta.url));
  const result = runNode(cwd, [directPath, '--import', pathToFileURL(join(cwd, 'setup.mjs')).href, 'isolated.mjs']);
  assert.equal(result.status, 1);
  assert.doesNotMatch(result.stdout, /ordinary success/);
  assert.match(result.stdout, /missing dependency/);
  assert.match(result.stdout, /pending support/);
  assert.match(result.stdout, /nested failure/);
  assert.match(result.stdout, /independent failure detail/);
  assert.match(result.stdout, /warning stays visible/);
  assert.match(result.stdout, /skipped 1/);
  assert.match(result.stdout, /todo 1/);
  const logPath = /^Full test log: (.+)$/m.exec(result.stderr)?.[1];
  assert.ok(logPath?.startsWith(join(tmpdir(), 'mixdog-test-output-')));
  t.after(() => rm(dirname(logPath), { recursive: true, force: true }));
  const log = await readFile(logPath, 'utf8');
  assert.match(log, /ordinary success/);
  assert.match(log, /independent failure detail/);
});
