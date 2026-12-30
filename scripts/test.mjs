#!/usr/bin/env node
import { realpathSync } from 'node:fs';
import { glob, stat } from 'node:fs/promises';
import { relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { beginReceipt, childrenOf, finishReceipt } from './ci/receipt.mjs';
import { DEFAULT_TEST_TIMEOUT_MS, LONG_TEST_TIMEOUT_MS, runNodeTests } from './lib/run-node-tests.mjs';
import {
  extractShardOption,
  loadShardWeights,
  selectWeightedShard,
  unweightedFiles,
  weightForFile,
} from './lib/weighted-shard.mjs';

const FILE_LANES = ['fast', 'slow', 'live', 'electron'];
const LANES = [...FILE_LANES, 'all'];

export const USAGE = `Usage: node scripts/test.mjs [--lane ${LANES.join('|')}] [--exclude-lane <lane>]...
                             [--exclude-path <path>]...
                             [--shard-weights <file>]
                             [--rerun-failed <n>] [--list] [--coverage]
                             [--changed | --changed-since <ref> | --changed-paths <path[,path...]|@file> | --changed-paths-file <file>]
                             [--import <spec>]... [--test-*]... [filter...]
  filter          substring of a file path; only matching files run.
  --changed       only the selected files whose relative imports, file URLs or
                  // @test-input declarations reach a repository change against
                  HEAD (edits, deletions and untracked files). An input
                  declaration is relative to its source file; a trailing slash
                  covers a directory. A changed --import preload selects every
                  test of the lane. Every changed path not accounted for by the
                  selection is listed with why; the exit code reflects only
                  test results.
  --changed-since <ref>
                  same selection against <ref> instead of HEAD (a commit range
                  like A..B compares those commits without untracked files).
  --changed-paths <path[,path...]|@file>
                  same selection for explicit changed path(s) instead of git
                  diff (repeatable; comma-separated or @file with one path per
                  line; paths may be cwd-relative, repo-relative or absolute).
  --changed-paths-file <file>
                  read explicit changed paths from <file> (one per line or
                  NUL-separated; "-" reads stdin), repeatable.
  --lane          fast is the default; electron needs a real desktop and only
                  runs with --lane electron or --lane all.
  --exclude-lane  drop one lane from the selection, repeatable. Electron and
                  window-capture tests cannot run twice at once, so a second
                  concurrent --lane all run uses --exclude-lane electron.
  --exclude-path  omit one file or directory relative to the invoking package,
                  repeatable.
  --rerun-failed <n>  re-run the failed files up to n times to classify flaky
                  tests. Default 0: no re-run; MIXDOG_TEST_RERUN_FAILED
                  overrides the default. A test that passes on a re-run is
                  reported as flaky; every failure still fails the run.
  Per-file timeout: --test-timeout (default 120000 ms for the fast lane, 600000
                  ms otherwise); MIXDOG_TEST_TIMEOUT_MS overrides, 0 disables.
  --import        forwarded to node (desktop passes its test-env and tsx loaders).
  --expose-gc     forwarded to node (the retention suites skip without it).
  --test-*        forwarded to node --test (e.g. --test-only).
  --test-name-pattern <regex>
                  only the tests whose name matches; the run fails when none does.
  --coverage      collect V8 coverage (NODE_V8_COVERAGE, no dependency) and fold
                  it into .runtime/coverage/coverage.json, which answers "did the
                  suite execute this function?" — see scripts/coverage-query.mjs.
                  Selection, lanes, reporting and exit codes are untouched.
  --list          print the selected files with their lane, run nothing.

Test-file rule: files run with --test-force-exit, so a file's top-level
evaluation (including any top-level await) must finish before its registered
tests do. A file that is force-exited first fails — tests registered after the
await would never run, and an await that never settles cannot be told apart.

Every run ends with a "[failure-summary]" block, printed after all other
output, naming each failed and flaky test by file and test name; every line of
it carries that tag, so it survives line filtering.`;

// Not all of `benchmarks`: its job directories hold thousands of run artifacts
// (some unreadable), so only the analysis and harness tooling that has tests is searched.
const ROOTS = [
  '.',
  'src',
  'scripts',
  'lib',
  'deploy',
  'benchmarks/terminal-bench-2.1/analysis',
  'benchmarks/terminal-bench-2.1/harness',
  'apps/mixdogd-npm',
  'packages',
];
const PATTERNS = ['**/*.test.mjs', '**/*-test.mjs'];
// The workspace packages are TypeScript: their tests are `.test.ts` as well
// (the root loader, tsx, runs them).
const ROOT_PATTERNS_BY_ROOT = { packages: [...PATTERNS, '**/*.test.ts'] };
// The package root is searched shallowly: a recursive pattern there would pull
// every workspace package into the invoking package's suite.
const ROOT_PATTERNS = ['*.test.mjs', '*-test.mjs'];
// One glob invocation shares directory reads across its patterns. Keep the
// root patterns shallow even though the other roots are recursive.
const DISCOVERY_PATTERNS = ROOTS.flatMap((root) =>
  root === '.' ? ROOT_PATTERNS : (ROOT_PATTERNS_BY_ROOT[root] ?? PATTERNS).map((pattern) => `${root}/${pattern}`)
);
const EXCLUDED_DIRS = new Set(['node_modules', '.runtime', 'out', 'dist', 'target']);
const inExcludedDir = (path) =>
  String(path)
    .split(/[\\/]/)
    .some((segment) => EXCLUDED_DIRS.has(segment));
// core-real runs these with the built core (release-gate.yml).
const PATHS_NEEDING_BUILT_CORE = [
  'scripts/rust-core',
  'benchmarks/terminal-bench-2.1/harness/anthropic_oauth_preflight_rust.test.mjs',
  'benchmarks/terminal-bench-2.1/harness/prebake-rust.test.mjs',
];
const matchesPath = (file, paths) => paths.some((path) => file === path || file.startsWith(`${path}/`));
const underExcludedPath = (file) => matchesPath(file, PATHS_NEEDING_BUILT_CORE);
const inPackageRoots = (file) =>
  ROOTS.some((root) => (root === '.' ? !file.includes('/') : file.startsWith(`${root}/`)));
const TEST_FILE_SUFFIX = /(\.test|-test)\.mjs$/;
const PACKAGES_TEST_FILE_SUFFIX = /((\.test|-test)\.mjs|\.test\.ts)$/;
const GLOB_META = /[*?[\]{}]/;
const CASE_INSENSITIVE_FS = process.platform === 'win32' || process.platform === 'darwin';

function isDiscoverableLiteralPath(file) {
  if (!file || GLOB_META.test(file)) return false;
  if (file.startsWith('/') || file.startsWith('./') || file.startsWith('../') || /^[A-Za-z]:/.test(file)) return false;
  const segments = file.split('/');
  if (segments.some((segment) => segment === '' || segment === '.' || segment === '..')) return false;
  if (!inPackageRoots(file)) return false;
  if (inExcludedDir(file) || underExcludedPath(file)) return false;
  const suffix = file.startsWith('packages/') ? PACKAGES_TEST_FILE_SUFFIX : TEST_FILE_SUFFIX;
  return suffix.test(file);
}

export function laneOf(file) {
  if (/\.live\.test\.mjs$/.test(file)) return 'live';
  if (/\.slow\.test\.mjs$/.test(file)) return 'slow';
  if (/\.electron\.test\.mjs$/.test(file)) return 'electron';
  return 'fast';
}

function rerunCount(value) {
  if (!/^\d+$/.test(String(value))) {
    throw new Error(`--rerun-failed requires a non-negative integer (got "${value}")`);
  }
  return Number(value);
}

// Every failure fails the run, locally and in CI: a test that passes only on a
// re-run is a defect to fix, not a pass. Re-runs happen only on an explicit
// --rerun-failed or MIXDOG_TEST_RERUN_FAILED, to classify a failure as flaky.
export function defaultRerunFailed(env = process.env) {
  return /^\d+$/.test(String(env.MIXDOG_TEST_RERUN_FAILED ?? '')) ? Number(env.MIXDOG_TEST_RERUN_FAILED) : 0;
}

function appendChangedPaths(options, value) {
  if (!value || value.startsWith('--')) {
    throw new Error('--changed-paths requires a path, comma-separated paths, or @file');
  }
  if (value.startsWith('@')) {
    const file = value.slice(1);
    if (!file) throw new Error('--changed-paths @file requires a file path');
    options.changedPathsFiles = [...(options.changedPathsFiles ?? []), file];
    return;
  }
  const entries = value.split(',').filter(Boolean);
  if (!entries.length) {
    throw new Error('--changed-paths requires a path, comma-separated paths, or @file');
  }
  options.changedPaths = [...(options.changedPaths ?? []), ...entries];
}

function changedSinceRef(ref) {
  if (!ref || ref.startsWith('-')) throw new Error('--changed-since requires a git ref');
  return ref;
}

function appendChangedPathsFile(options, file) {
  if (!file || (file !== '-' && file.startsWith('--'))) {
    throw new Error('--changed-paths-file requires a file path');
  }
  options.changedPathsFiles = [...(options.changedPathsFiles ?? []), file];
}

export function parseArgs(argv) {
  const options = { lane: 'fast', list: false, nodeArgs: [], filters: [] };
  for (let index = 0; index < argv.length; index++) {
    const arg = argv[index];
    if (arg === '--lane') options.lane = argv[++index];
    else if (arg.startsWith('--lane=')) options.lane = arg.slice('--lane='.length);
    else if (arg === '--list') options.list = true;
    else if (arg === '--coverage') options.coverage = true;
    // Two session-lane suites measure retention with `globalThis.gc` and skip without it; a lane that must run them passes this.
    else if (arg === '--expose-gc') options.nodeArgs.push(arg);
    else if (arg === '--changed') options.changed = true;
    else if (arg === '--changed-since') options.changedSince = changedSinceRef(argv[++index]);
    else if (arg.startsWith('--changed-since='))
      options.changedSince = changedSinceRef(arg.slice('--changed-since='.length));
    else if (arg === '--changed-paths') appendChangedPaths(options, argv[++index]);
    else if (arg.startsWith('--changed-paths=')) appendChangedPaths(options, arg.slice('--changed-paths='.length));
    else if (arg === '--changed-paths-file') appendChangedPathsFile(options, argv[++index]);
    else if (arg.startsWith('--changed-paths-file='))
      appendChangedPathsFile(options, arg.slice('--changed-paths-file='.length));
    else if (arg === '--help' || arg === '-h') options.help = true;
    else if (arg === '--exclude-lane') options.excludeLanes = [...(options.excludeLanes ?? []), argv[++index]];
    else if (arg.startsWith('--exclude-lane='))
      options.excludeLanes = [...(options.excludeLanes ?? []), arg.slice('--exclude-lane='.length)];
    else if (arg === '--exclude-path') {
      const path = argv[++index];
      if (!path || path.startsWith('--')) throw new Error('--exclude-path requires a path');
      options.excludePaths = [
        ...(options.excludePaths ?? []),
        path.replaceAll('\\', '/').replace(/^\.\//, '').replace(/\/+$/, ''),
      ];
    } else if (arg === '--shard-weights') {
      const file = argv[++index];
      if (!file || file.startsWith('--')) throw new Error('--shard-weights requires a file path');
      options.shardWeights = file;
    } else if (arg.startsWith('--shard-weights=')) {
      const file = arg.slice('--shard-weights='.length);
      if (!file) throw new Error('--shard-weights requires a file path');
      options.shardWeights = file;
    } else if (arg === '--rerun-failed') options.rerunFailed = rerunCount(argv[++index]);
    else if (arg.startsWith('--rerun-failed=')) options.rerunFailed = rerunCount(arg.slice('--rerun-failed='.length));
    else if (arg === '--import') {
      const spec = argv[++index];
      if (spec === undefined) throw new Error('--import requires a value');
      options.nodeArgs.push(arg, spec);
    } else if (['--test-timeout', '--test-concurrency', '--test-name-pattern', '--test-skip-pattern'].includes(arg)) {
      const value = argv[++index];
      if (value === undefined) throw new Error(`${arg} requires a value`);
      options.nodeArgs.push(`${arg}=${value}`);
    } else if (arg.startsWith('--import=') || arg.startsWith('--test-')) options.nodeArgs.push(arg);
    else options.filters.push(arg.replaceAll('\\', '/'));
  }
  if (!LANES.includes(options.lane)) {
    throw new Error(`unknown lane "${options.lane}" (${LANES.join('|')})`);
  }
  for (const lane of options.excludeLanes ?? []) {
    if (!FILE_LANES.includes(lane)) {
      throw new Error(`unknown excluded lane "${lane}" (${FILE_LANES.join('|')})`);
    }
  }
  const changeModes = [
    options.changed ? '--changed' : null,
    options.changedSince !== undefined ? '--changed-since' : null,
    options.changedPaths !== undefined || options.changedPathsFiles !== undefined
      ? '--changed-paths/--changed-paths-file'
      : null,
  ].filter(Boolean);
  if (changeModes.length > 1) {
    throw new Error(`cannot combine ${changeModes.join(' and ')}`);
  }
  return options;
}

export async function discoverTestFiles(cwd = process.cwd()) {
  const files = new Set();
  for await (const entry of glob(DISCOVERY_PATTERNS, { cwd, exclude: inExcludedDir })) {
    const file = entry.replaceAll('\\', '/');
    if (!underExcludedPath(file)) files.add(file);
  }
  return [...files].sort();
}

export async function resolveLiteralTestFiles(options, cwd = process.cwd()) {
  if (hasChangeSelection(options) || options.filters.length === 0) return null;
  const excludedLanes = new Set(options.excludeLanes ?? []);
  const excludePaths = options.excludePaths ?? [];
  const unique = [...new Set(options.filters)];
  for (const filter of unique) {
    if (!isDiscoverableLiteralPath(filter)) return null;
    const lane = laneOf(filter);
    if (!laneSelected(options.lane, lane) || excludedLanes.has(lane)) return null;
    if (matchesPath(filter, excludePaths)) return null;
  }
  let realCwd = null;
  if (CASE_INSENSITIVE_FS) {
    try {
      realCwd = realpathSync.native(cwd);
    } catch {
      return null;
    }
  }
  const verified = await Promise.all(
    unique.map(async (filter) => {
      const fullPath = resolve(cwd, filter);
      try {
        const info = await stat(fullPath);
        if (!info.isFile()) return false;
        if (realCwd !== null) {
          const realFile = realpathSync.native(fullPath);
          if (relative(realCwd, realFile).replaceAll('\\', '/') !== filter) return false;
        }
        return true;
      } catch {
        return false;
      }
    })
  );
  if (verified.some((ok) => !ok)) return null;
  return unique.sort();
}

export function laneSelected(lane, fileLane) {
  return lane === 'all' || lane === fileLane;
}

export function selectTestFiles(files, { lane, filters, excludeLanes = [], excludePaths = [] }) {
  const excluded = new Set(excludeLanes);
  return files
    .filter((file) => laneSelected(lane, laneOf(file)) && !excluded.has(laneOf(file)))
    .filter((file) => !matchesPath(file, excludePaths))
    .filter((file) => filters.length === 0 || filters.some((filter) => file.includes(filter)));
}

// MIXDOG_RECEIPT=<file> (scripts/ci/receipt.mjs): created here before anything runs, filled by the skip reporter, closed when the last
// test process ends. The variable is removed from the environment the tests inherit and MIXDOG_CHILD_RECEIPTS is set instead, so a runner
// a test starts writes its own receipt, not the lane's. The reporter is the fourth piped from one stream, so MaxListenersExceededWarning is off.
const SKIP_REPORTER = new URL('./ci/skip-reporter.mjs', import.meta.url);
export function skipReportArgs(env = process.env) {
  const file = env.MIXDOG_RECEIPT;
  if (!file) return [];
  delete env.MIXDOG_RECEIPT;
  beginReceipt(resolve(file), 'node');
  env.MIXDOG_CHILD_RECEIPTS = childrenOf(resolve(file));
  const reporter = new URL(SKIP_REPORTER);
  reporter.searchParams.set('out', resolve(file));
  return [
    '--disable-warning=MaxListenersExceededWarning',
    `--test-reporter=${reporter.href}`,
    '--test-reporter-destination=stdout',
  ];
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  const leavesEvidence = Boolean(process.env.MIXDOG_RECEIPT) && !options.help && !options.list;
  // A run that leaves evidence for the release proof is one execution of each test: a re-run that turns a failure green would hide it.
  if (leavesEvidence && (options.rerunFailed ?? defaultRerunFailed()) > 0) {
    throw new Error(
      '--rerun-failed and MIXDOG_TEST_RERUN_FAILED are not allowed in a run that leaves release evidence (MIXDOG_RECEIPT)'
    );
  }
  const receipt = leavesEvidence ? resolve(process.env.MIXDOG_RECEIPT) : null;
  options.nodeArgs.push(...(leavesEvidence ? skipReportArgs() : []));
  let threw = true;
  try {
    await run(options);
    threw = false;
  } finally {
    if (receipt) finishReceipt(receipt, threw ? 1 : (process.exitCode ?? 0));
  }
}

function hasChangeSelection(options) {
  return Boolean(
    options.changed ||
      options.changedSince !== undefined ||
      options.changedPaths !== undefined ||
      options.changedPathsFiles !== undefined
  );
}

function runsWholeLane(options) {
  const narrowed =
    options.filters.length > 0 ||
    options.excludeLanes ||
    options.excludePaths ||
    options.shardWeights ||
    options.nodeArgs.some((arg) => arg.startsWith('--test-shard'));
  return !narrowed && !hasChangeSelection(options);
}

function resolveChangedFiles(changes, options, cwd = process.cwd()) {
  if (options.changed) return changes.changedFiles(cwd);
  if (options.changedSince !== undefined) return changes.changedFiles(cwd, options.changedSince);
  const raw = [
    ...(options.changedPaths ?? []),
    ...(options.changedPathsFiles ?? []).flatMap((file) => changes.readChangedPathsFile(file, cwd)),
  ];
  return changes.normalizeChangedPaths(raw, cwd);
}

function explainUnaccounted(file, reachingOtherTests, options) {
  if (reachingOtherTests.length) {
    const excludedLanes = new Set(options.excludeLanes ?? []);
    const inSelectedLane = reachingOtherTests.filter(
      (testFile) => laneSelected(options.lane, laneOf(testFile)) && !excludedLanes.has(laneOf(testFile))
    );
    if (!inSelectedLane.length) {
      const lanes = [...new Set(reachingOtherTests.map(laneOf))].sort();
      return `only reached in ${lanes.join('/')} lane`;
    }
    const notExcludedPath = inSelectedLane.filter((testFile) => !matchesPath(testFile, options.excludePaths ?? []));
    if (!notExcludedPath.length) return 'excluded by --exclude-path';
    return 'only reached by tests outside filters';
  }
  if (!inPackageRoots(file)) return 'outside this package';
  if (underExcludedPath(file)) return 'excluded path (needs the built core)';
  if (matchesPath(file, options.excludePaths ?? [])) return 'excluded by --exclude-path';
  if (inExcludedDir(file)) return 'excluded directory';
  return 'no test reaches it';
}

// Returns the selected files that a change reaches, or null once it has reported that none do.
function narrowToChanged(changes, changed, discovered, files, options, preloads = [], cwd = process.cwd()) {
  const imports = changes.createImportGraph(cwd, new Set(changed));
  const selectedAnalysis = changes.analyzeChangedTests(files, changed, cwd, { importsOf: imports, preloads });
  const reached = selectedAnalysis.selected;
  const unaccountedFiles = selectedAnalysis.unreached;
  let otherAnalysis = null;
  if (unaccountedFiles.length) {
    const selectedSet = new Set(files);
    const otherTests = discovered.filter((file) => !selectedSet.has(file));
    if (otherTests.length) {
      otherAnalysis = changes.analyzeChangedTests(otherTests, unaccountedFiles, cwd, {
        importsOf: imports,
        preloads,
      });
    }
  }
  if (selectedAnalysis.affectedPreloads.length && reached.length) {
    console.error(
      `--changed: --import preload ${selectedAnalysis.affectedPreloads.join(', ')} reaches a changed file; selecting all ${reached.length} ${options.lane} test file(s)`
    );
  }
  if (unaccountedFiles.length) {
    console.error(`--changed: ${unaccountedFiles.length} changed file(s) not accounted for by this selection:`);
    for (const file of unaccountedFiles) {
      const reachingOther = otherAnalysis ? changes.reachingTestsFor(otherAnalysis, file) : [];
      const reason = explainUnaccounted(file, reachingOther, options);
      console.error(`  ${file} (${reason})`);
    }
  }
  if (!reached.length) {
    console.error(`--changed: no ${options.lane} test file matching the filters reaches a changed file`);
    return null;
  }
  return reached;
}

async function run(options) {
  if (options.help) {
    console.log(USAGE);
    return;
  }
  // The root package loads TypeScript through tsx; apps/desktop passes its own loader, apps/relay has none.
  const rootPackage = resolve(fileURLToPath(new URL('..', import.meta.url)));
  const rootLoader =
    resolve(process.cwd()) === rootPackage ? ['--import', new URL('./test-tsx.mjs', import.meta.url).href] : [];
  const changes = hasChangeSelection(options) ? await import('./lib/changed-tests.mjs') : null;
  const changed = changes ? resolveChangedFiles(changes, options) : null;
  // No tests or unreached paths can be reported when there are no changes.
  const literalFiles = changes ? null : await resolveLiteralTestFiles(options);
  const discovered = literalFiles ? null : changed?.length === 0 ? [] : await discoverTestFiles();
  let files = literalFiles ?? selectTestFiles(discovered, options);
  if (changes) {
    const preloads = changes.extractImportPreloads([...rootLoader, ...options.nodeArgs]);
    files = narrowToChanged(changes, changed, discovered, files, options, preloads);
    if (!files) return;
  }
  let nodeArgs = options.nodeArgs;
  let durationHints;
  if (options.shardWeights) {
    const { shard, rest } = extractShardOption(nodeArgs);
    if (!shard) throw new Error('--shard-weights requires --test-shard=<index>/<count>');
    const laneWeights = loadShardWeights(options.shardWeights, options.lane);
    const unweighted = unweightedFiles(files, laneWeights);
    if (shard.index === 1 && unweighted.length > 0) {
      // On stderr: --list prints only files on stdout. GitHub reads the annotation from either.
      console.error(
        `::warning::${unweighted.length} of ${files.length} ${options.lane} test files have no weight in ${options.shardWeights}: ${unweighted.join(' ')}`
      );
    }
    files = selectWeightedShard(files, { ...shard, ...laneWeights });
    if (options.lane === 'slow') {
      durationHints = Object.fromEntries(files.map((file) => [file, weightForFile(file, laneWeights)]));
    }
    nodeArgs = rest;
  }
  if (options.list) {
    for (const file of files) console.log(`${laneOf(file).padEnd(5)} ${file}`);
    return;
  }
  if (files.length === 0) {
    console.error(`no ${options.lane} test files match ${options.filters.join(' ') || '(everything)'}`);
    process.exitCode = 1;
    return;
  }
  await runNodeTests(
    [
      ...rootLoader,
      ...nodeArgs,
      // node:test `mock.module` (module-boundary stubs such as the pinned fetch
      // in the browser-document live suite) is still flag-gated on 22/24.
      '--experimental-test-module-mocks',
      '--test',
      // A suite that leaves a handle open (a session runtime closed without
      // waiting for its children) must not hang the whole run.
      '--test-force-exit',
    ],
    files,
    {
      coverage: options.coverage === true,
      rerunFailed: options.rerunFailed ?? defaultRerunFailed(),
      testTimeoutMs: options.lane === 'fast' ? DEFAULT_TEST_TIMEOUT_MS : LONG_TEST_TIMEOUT_MS,
      orderByDuration: options.lane !== 'fast',
      durationHints,
      suite: runsWholeLane(options) ? options.lane : undefined,
    }
  );
}

const invoked = process.argv[1] ? resolve(process.argv[1]) : '';
if (invoked === fileURLToPath(import.meta.url)) await main();
