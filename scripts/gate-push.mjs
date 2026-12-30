#!/usr/bin/env node
// `npm run gate:local`: what is about to be pushed (the commits past origin/main), checked here with the checks of
// .github/workflows/release-gate.yml that the change touches (docs/testing.md, "Local gate").
// Usage: npm run gate:local [-- --base <ref>] [--list] [--full [gate-local.mjs arguments]]
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { stripVTControlCharacters } from 'node:util';
import { parse } from 'yaml';
import { clippyDepPackages } from './ci/clippy-graph.mjs';
import { TEST_PROGRAMS } from './ci/core-inputs.mjs';
import { readWorkspace, selectCore } from './ci/core-select.mjs';
import {
  defaultTsxCacheDir,
  INSTALL_DIRS,
  isProcessAlive,
  parseWorktreeEntries,
  runParallelInstalls,
  stopTrackedChildren,
} from './gate-local-clean.mjs';
import { processSnapshot } from './lib/run-node-tests.mjs';
import { OWNED_ENV, watchOwner } from './lib/test-run-owner.mjs';
import { findCargoGateScript } from './protocol-codegen.mjs';
import { laneOf } from './test.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const DAEMON = 'mixdog-app-server-daemon';
// Their `it` targets failed in CI on changes of other crates.
const INTEGRATION = ['mixdog-app-protocol', 'mixdog-testkit'];
const WIRING = 'scripts/ci/release-gate-wiring.slow.test.mjs';
const COVERAGE = 'scripts/ci/coverage/coverage.slow.test.mjs';

// Its hash covers the files as a Linux checkout has them.
const VOICE = /check-voice-runtime-inputs/;
// When a check of the gate can fail through a change; a check not named here runs on every change.
const TRIGGERS = [
  [VOICE, ({ changed }) => changed.some((f) => /voice|build-ffmpeg-runtime|^src\/runtime\/channels\/data\//.test(f))],
  [
    /core-inputs\.mjs/,
    ({ changed, core }) => core.core_scope !== 'none' || changed.some((f) => f.startsWith('scripts/ci/')),
  ],
  [
    /lane-core-reads/,
    ({ changed }) =>
      changed.some((f) =>
        /^(?:apps\/(?:desktop|mixdogd-npm)|src|scripts|packages|bin|native\/core|\.github\/workflows)\//.test(f)
      ),
  ],
  [
    /set-core-version/,
    ({ changed }) => changed.some((f) => /^(?:native\/|scripts\/|package\.json$|rust-toolchain)/.test(f)),
  ],
];

/**
 * The checks of the gate's first job that can refuse a commit, taken from the workflow: the `run` steps of job `checks`
 * (of `changes` where there is none) that call node, produce no output (`id`) and are not advisory.
 */
export function gateChecks(jobs, context) {
  const job = jobs.checks ?? jobs.changes;
  const checks = (job?.steps ?? []).filter(
    (step) => step.run && !step.id && !step['continue-on-error'] && /\bnode\b/.test(step.run)
  );
  if (!checks.length) {
    throw new Error('release-gate.yml has no check step in job `checks` or `changes`: was the job renamed?');
  }
  return checks
    .filter((step) => TRIGGERS.find(([script]) => script.test(step.run))?.[1](context) ?? true)
    .map((step) => ({
      name: step.name,
      cwd: '.',
      bash: step.run,
      linuxCheckout: VOICE.test(step.run),
      env: Object.fromEntries(
        Object.entries(step.env ?? {}).map(([key, value]) => [
          key,
          String(value).replace(
            /\$\{\{ (?:needs\.changes|steps\.paths)\.outputs\.(\w+) \}\}/g,
            (_, name) => context.flags[name] ?? ''
          ),
        ])
      ),
    }));
}

/**
 * The half of the last job's `wrong leg` that needs no run: a test file a workflow command names in a slot that no routing
 * clause of the file names.
 * @param {object} jobs the jobs of release-gate.yml
 * @param {{ source: string, requires?: { anyOf: string[] }[] }[]} units the inventory's test files
 * @param {{ legs: { id: string, job: string, slots: { id: string }[] }[] }} plan
 */
export function slotProblems(jobs, units, plan) {
  const problems = [];
  for (const [job, { steps = [] }] of Object.entries(jobs)) {
    for (const step of steps) {
      for (const line of String(step.run ?? '').split('\n')) {
        const slot = /MIXDOG_SLOT=([\w-]+)/.exec(line)?.[1] ?? step.env?.MIXDOG_SLOT;
        const call =
          /(?:npm (?:test|run (test(?::\w+)?))(?: --prefix (\S+))?(?: --[\w-]+)*? -- |node scripts\/test\.mjs )(.*)$/.exec(
            line
          );
        if (!slot || !call) continue;
        const [, script, prefix = '', rest] = call;
        const lane = script === 'test:slow' ? 'slow' : script === 'test:electron' ? 'electron' : 'fast';
        const words = rest.trim().split(/\s+/);
        const excluded = words.filter((_, i) => words[i - 1] === '--exclude-path');
        const named = words.filter((word, i) => !word.startsWith('-') && words[i - 1] !== '--exclude-path');
        const legs = plan.legs.filter((leg) => leg.job === job && leg.slots.some((entry) => entry.id === slot));
        for (const { source, requires = [] } of units) {
          if (prefix && !source.startsWith(`${prefix}/`)) continue;
          const file = prefix ? source.slice(prefix.length + 1) : source;
          if (laneOf(file) !== lane || excluded.includes(file) || !named.some((word) => file.includes(word))) continue;
          const wanted = requires.flatMap((clause) => clause.anyOf);
          if (!legs.some((leg) => wanted.includes(`${leg.id}#${slot}`))) {
            problems.push(`wrong leg: ${source} runs in ${job}#${slot}, which no routing clause of plan.json names`);
          }
        }
      }
    }
  }
  return problems;
}

/**
 * The exceptions this change leaves stale: their file is gone, or the case they name was in it before the change and is
 * not now.
 * @param {{ id: string[] }[]} exceptions
 * @param {object} tree
 * @param {Set<string>} tree.tracked
 * @param {string[]} tree.changed
 * @param {(id: string[], rev: 'base' | 'head') => boolean} tree.names does the case's source name it at that commit
 */
export function staleExceptions(exceptions, { tracked, changed, names }) {
  const problems = new Set();
  for (const { id } of exceptions) {
    const [kind, file] = id;
    const touched =
      kind === 'rust' ? changed.some((f) => f.startsWith(`${path.posix.dirname(file)}/`)) : changed.includes(file);
    if (!tracked.has(file)) problems.add(`stale exception: ${file} is gone (${id.at(-1)})`);
    else if (touched && names(id, 'base') && !names(id, 'head')) {
      problems.add(`stale exception: ${file} no longer has ${id.at(-1)}`);
    }
  }
  return [...problems];
}

/** The crates whose folder holds a changed file. */
export function changedCrates(changed, crates) {
  const names = new Set();
  for (const file of changed) {
    const owner = crates
      .filter((crate) => file.startsWith(`${crate.dir}/`))
      .sort((a, b) => b.dir.length - a.dir.length)[0];
    if (owner && owner.name !== 'mixdog-workspace-hack') names.add(owner.name);
  }
  return [...names].sort();
}

/** The packages outside `names` whose programs the tests of `names` start. */
function programPackages(names, crates) {
  const dirs = crates.filter((crate) => names.includes(crate.name)).map((crate) => `${crate.dir}/`);
  const needed = Object.entries(TEST_PROGRAMS)
    .filter(([file]) => dirs.some((dir) => file.startsWith(dir)))
    .flatMap(([, entry]) => entry.packages);
  return [...new Set(needed)].filter((name) => !names.includes(name)).sort();
}

/**
 * The checks of a change, cheapest first.
 * @param {object} input
 * @param {object} [input.gate] the jobs of release-gate.yml
 * @param {string[]} input.changed the committed paths
 * @param {Record<string, string>} input.flags the outputs of the gate's `paths` step
 * @param {{ core_scope: string, core_packages: string }} input.core what core-select.mjs selects
 * @param {{ name: string, dir: string, requiredFeatures: string[], testFeatures: string[] }[]} input.crates
 * @param {string[]} input.clippyPackages the daemon's workspace dependencies, which CI lints
 * @param {{ fast: number, slow: number }} input.desktop how many desktop test files the change reaches in each lane
 * @param {string | null} input.cargoGate
 * @param {string} input.range
 * @param {(file: string) => boolean} [input.exists]
 */
export function planChecks({
  gate = {},
  changed,
  flags,
  core,
  crates,
  clippyPackages,
  desktop,
  cargoGate,
  range,
  tools = [],
  exists = (file) => fs.existsSync(path.join(root, file)),
}) {
  if (!changed.length) return [];
  const on = (name) => flags[name] === 'true';
  const own = changedCrates(changed, crates);
  const cargo = (name, args) => ({
    name,
    cwd: 'native/core',
    argv: cargoGate ? ['pwsh', '-NoProfile', '-NonInteractive', '-File', cargoGate, ...args] : ['cargo', ...args],
  });
  // The gate adds the crates' test features itself.
  const features = (names) => {
    if (cargoGate) return [];
    const list = crates
      .filter((crate) => names.includes(crate.name))
      .flatMap((crate) => [...crate.requiredFeatures, ...crate.testFeatures].map((f) => `${crate.name}/${f}`));
    return list.length ? ['--features', [...new Set(list)].join(',')] : [];
  };
  const packages = (names) => names.flatMap((name) => ['-p', name]);
  // Tests that start another package's program run in a step of their own, whose one Cargo build leaves the program beside them;
  // the filter that keeps that package's own tests out would cost every other crate the build gate's partitions.
  const nextest = (name, names, options) => {
    const starting = names.filter((one) => programPackages([one], crates).some((needed) => !names.includes(needed)));
    const run = (label, selected, programs = []) =>
      cargo(label, [
        'nextest',
        'run',
        ...packages([...selected, ...programs]),
        ...features([...selected, ...programs]),
        ...(programs.length ? ['-E', programs.map((one) => `not package(=${one})`).join(' and ')] : []),
        ...options,
      ]);
    const others = names.filter((one) => !starting.includes(one));
    if (others.length) steps.push(run(name, others));
    if (starting.length) steps.push(run(`${name} with programs`, starting, programPackages(starting, crates)));
  };
  const desktopLane = (name, script) => ({
    name,
    cwd: 'apps/desktop',
    shell: `npm run ${script} --silent -- --changed-since ${range}`,
  });

  const steps = gateChecks(gate, { changed, core, flags });
  if (changed.some((file) => file === 'CHANGELOG.md' || file.startsWith('changelog/')))
    steps.push({ name: 'changelog-locales' });
  if (core.core_scope !== 'none') {
    steps.push({
      name: 'test-features',
      cwd: '.',
      argv: ['node', 'scripts/rust-core/check-test-feature-drift.mjs'],
    });
  }
  if (on('rustfmt')) {
    // A change of the format's own settings reformats everything; any other one only the crates it touches.
    const all = changed.some((file) => /^(?:native\/rustfmt\.toml|rust-toolchain\.toml)$/.test(file));
    const outside = changed.some(
      (file) => /^native\/core\/.*\.rs$/.test(file) && !crates.some((crate) => file.startsWith(`${crate.dir}/`))
    );
    const formatted = changedCrates(
      changed.filter((file) => file.endsWith('.rs')),
      crates
    );
    if (all || outside) steps.push(cargo('rustfmt', ['fmt', '--all', '--', '--check']));
    else if (formatted.length) steps.push(cargo('rustfmt', ['fmt', ...packages(formatted), '--', '--check']));
    const touched = changed.map((file) => /^native\/([^/]+)\/.*\.rs$/.exec(file)?.[1]);
    for (const tool of [...new Set(all ? tools : touched)].sort()) {
      if (!tool || tool === 'core') continue;
      if (tool === 'mixdog-browser-import') {
        steps.push({
          name: `rustfmt ${tool}`,
          cwd: '.',
          argv: ['rustfmt', '--check', '--edition', '2021', `native/${tool}/src/main.rs`],
        });
      } else if (exists(`native/${tool}/Cargo.toml`)) {
        steps.push(cargo(`rustfmt ${tool}`, ['fmt', '--manifest-path', `../${tool}/Cargo.toml`, '--', '--check']));
      }
    }
    if (changed.some((file) => file.startsWith('scripts/rust-core/tree-helper/'))) {
      steps.push(
        cargo('rustfmt tree-helper', [
          'fmt',
          '--manifest-path',
          '../../scripts/rust-core/tree-helper/Cargo.toml',
          '--',
          '--check',
        ])
      );
    }
  }
  steps.push({ name: 'coverage-inventory' });
  if (changed.some((file) => /^(?:\.github\/|scripts\/ci\/coverage\/)/.test(file))) {
    steps.push({ name: 'coverage-tests', cwd: '.', argv: ['node', 'scripts/test-direct.mjs', COVERAGE] });
  }
  // check:source starts with typecheck:shell.
  if (on('relay'))
    steps.push({ name: 'mobile check:source', cwd: '.', shell: 'npm run check:source --prefix apps/mobile' });
  else if (on('mobile') || on('packages') || on('desktop_sources')) {
    steps.push({ name: 'mobile typecheck:shell', cwd: '.', shell: 'npm run typecheck:shell --prefix apps/mobile' });
  }
  if (desktop.fast) steps.push(desktopLane('desktop fast', 'test'));
  if (on('runtime'))
    steps.push({ name: 'release-gate-wiring', cwd: '.', argv: ['node', 'scripts/test-direct.mjs', WIRING] });
  const linted = own.filter((name) => name !== DAEMON && clippyPackages.includes(name));
  if (linted.length) {
    steps.push(cargo('clippy', ['clippy', ...packages(linted), ...features(linted), '--', '-D', 'warnings']));
  }
  if (own.includes(DAEMON)) {
    steps.push(
      cargo('clippy daemon', ['clippy', '-p', DAEMON, '--all-targets', ...features([DAEMON]), '--', '-D', 'warnings'])
    );
  }
  nextest('nextest', own, ['--no-fail-fast', '--no-tests=pass']);
  const selected = core.core_scope === 'all' ? INTEGRATION : core.core_packages.split(' ');
  const integration = INTEGRATION.filter((name) => selected.includes(name) && !own.includes(name));
  nextest('nextest it', integration, ['--test', 'it', '--no-fail-fast']);
  if (desktop.slow) steps.push(desktopLane('desktop slow', 'test:slow'));
  return steps;
}

// What the gate's lanes, by the outputs of its `paths` step, run that no check here does.
const NOT_RUN = [
  ['runtime', 'root Node lanes (--full)'],
  ['desktop', 'desktop build and types (--full), Electron and live lanes'],
  ['desktop_windows', 'desktop Windows suites'],
  ['desktop_computer', 'desktop computer suites'],
  ['packages', 'packages typecheck and client suite'],
  ['relay', 'relay suites and phone e2e'],
  ['mobile', 'mobile scripts'],
  ['core_scripts', 'core-real'],
  ['patch', 'native patch tests'],
  ['graph', 'native graph tests'],
  ['browser_import', 'native browser-import tests'],
  ['secure_desktop', 'native secure-desktop tests'],
  ['window', 'native window tests'],
  ['computer', 'native computer tests'],
  ['spawn', 'native spawn tests'],
];

// Checks of the gate inside jobs the list above does not name: a job by its id, a step by its command.
const LEFT_OUT = ['core-entry', /rust-crates-notice\.mjs/, /core-align\.mjs/, /i18n:check/];

/** Those of LEFT_OUT whose condition in the workflow holds; a term that is no comparison of an output counts as true. */
function leftOut(jobs, outputs) {
  const holds = (when = '') =>
    when.split('||').some((all) =>
      all.split('&&').every((term) => {
        const [, name, operator, value] = /outputs\.(\w+) ([=!]=) '([^']*)'/.exec(term) ?? [];
        return !name || (String(outputs[name] ?? '') === value) === (operator === '==');
      })
    );
  return LEFT_OUT.flatMap((wanted) => {
    const found = Object.entries(jobs).flatMap(([id, job]) =>
      typeof wanted === 'string'
        ? id === wanted
          ? [{ name: id, when: job.if }]
          : []
        : (job.steps ?? [])
            .filter((step) => wanted.test(step.run ?? ''))
            .map((step) => ({ name: `${id}: ${step.name}`, when: job.if ?? step.if }))
    );
    if (!found.length) throw new Error(`release-gate.yml has no ${wanted}: was it renamed?`);
    return found.filter(({ when }) => holds(when)).map(({ name }) => name);
  });
}

/** What the change makes CI run and this machine's checks leave out. */
export function notChecked(flags, core, own, jobs) {
  const skipped = ['macOS', 'Linux', ...NOT_RUN.filter(([flag]) => flags[flag] === 'true').map(([, what]) => what)];
  skipped.push(...leftOut(jobs, { ...flags, ...core }));
  if (core.core_scope === 'all') skipped.push('crates without a changed file');
  else if (core.core_scope === 'packages') {
    const dependents = core.core_packages.split(' ').filter((name) => !own.includes(name));
    if (dependents.length) skipped.push(`${dependents.length} dependent crate(s)`);
  }
  if (core.core_pg) skipped.push('Postgres profiles');
  if (core.core_doctests && core.core_doctests !== '[]') skipped.push('core doctests');
  return skipped;
}

/** What failed, by name, from a check's output. */
export function failureNames(output) {
  const text = stripVTControlCharacters(output);
  const names = new Set();
  const lines = text.split(/\r?\n/);
  lines.forEach((line, index) => {
    const found =
      /\[failure-summary\] ((?:RUN FAILED|HUNG|FAILED|FLAKY).*)$/.exec(line)?.[1] ??
      /^\s*(?:FAIL|TIMEOUT|ABORT|SIG[A-Z]+)\s+\[[^\]]*\]\s+(?:\([^)]*\)\s+)?(\S.*)$/.exec(line)?.[1] ??
      /^Diff in (.+?):\d+/.exec(line)?.[1] ??
      /^\s*✖ (?!failing tests)(.+?)(?: \([\d.]+m?s\))?$/.exec(line)?.[1] ??
      /^::error::(.*)$/.exec(line)?.[1] ??
      /^(\S.*error TS\d+: .*)$/.exec(line)?.[1];
    if (found) names.add(found.trim());
    else if (/^error(?:\[\w+\])?: (?!could not compile|test run failed|command )/.test(line)) {
      const at = lines.slice(index + 1, index + 4).find((next) => next.includes('--> '));
      names.add(at ? `${line.trim()} (${at.split('--> ')[1].trim()})` : line.trim());
    }
  });
  return [...names];
}

const git = (args) => execFileSync('git', args, { cwd: root, encoding: 'utf8', windowsHide: true, maxBuffer: 1 << 28 });
const gitList = (args) => git(args).split('\0').filter(Boolean);

const bash =
  process.platform === 'win32' ? `${process.env.ProgramFiles || 'C:/Program Files'}/Git/bin/bash.exe` : 'bash';

const workflowJobs = (work) =>
  parse(fs.readFileSync(path.join(work, '.github/workflows/release-gate.yml'), 'utf8'), { maxAliasCount: -1 }).jobs;

/** The outputs of the gate's own `paths` step, run on base..head as for a pull request, which never widens to every lane. */
function gatePathFlags(jobs, work, base, head, scratch) {
  const step = jobs.changes.steps.find((entry) => entry.id === 'paths');
  const posix = (file) => file.replaceAll('\\', '/');
  const output = path.join(scratch, 'paths.out');
  const script = [
    // The step fetches its base with --depth=1, which would make this clone shallow.
    'git() { if [[ "$1" == fetch ]]; then return 0; fi; command git "$@"; }',
    step.run.replaceAll('/tmp/', `${posix(scratch)}/`),
  ].join('\n');
  const result = spawnSync(bash, ['--noprofile', '--norc', '-s'], {
    cwd: work,
    input: script,
    encoding: 'utf8',
    windowsHide: true,
    env: {
      ...process.env,
      // What the step reads of its workflow's expressions is empty here unless set below.
      ...Object.fromEntries(Object.keys(step.env ?? {}).map((key) => [key, ''])),
      EVENT_NAME: 'pull_request',
      PR_BASE: base,
      PUSH_BASE: '',
      GITHUB_SHA: head,
      GITHUB_OUTPUT: posix(output),
      GITHUB_STEP_SUMMARY: posix(path.join(scratch, 'summary')),
      PASSED: '',
      PROVEN: '',
      FULL_GATE: 'false',
      HEAD_MESSAGE: '',
      ACTOR: '',
    },
  });
  if (result.status !== 0) throw new Error(`the gate's paths step failed: ${result.stderr ?? result.error?.message}`);
  return Object.fromEntries(
    fs
      .readFileSync(output, 'utf8')
      .split(/\r?\n/)
      .filter(Boolean)
      .map((line) => [line.slice(0, line.indexOf('=')), line.slice(line.indexOf('=') + 1)])
  );
}

/** The changed files of the package that neither lane's listing accounts for, each with the reason scripts/test.mjs gives. */
export function unreachedFiles(...listings) {
  const [first, ...others] = listings.map(
    (text) =>
      new Map([...text.matchAll(/^ {2}(\S.*) \(([^()]+(?:\([^()]*\))?)\)\r?$/gm)].map(([, file, why]) => [file, why]))
  );
  return [...first]
    .filter(([file, why]) => why !== 'outside this package' && others.every((listing) => listing.has(file)))
    .map(([file, why]) => `${file} (${why})`);
}

function desktopSelection(work, range) {
  const dir = path.join(work, 'apps/desktop');
  const { scripts } = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8'));
  const list = (script) => {
    const [, ...args] = scripts[script].split(/\s+/);
    const listed = spawnSync(process.execPath, [...args, '--changed-since', range, '--list'], {
      cwd: dir,
      encoding: 'utf8',
      windowsHide: true,
    });
    if (listed.status !== 0) throw new Error(`apps/desktop ${script} --list failed: ${listed.stderr}`);
    return { count: listed.stdout.split(/\r?\n/).filter(Boolean).length, said: listed.stderr };
  };
  const [fast, slow] = [list('test'), list('test:slow')];
  return { fast: fast.count, slow: slow.count, unreached: unreachedFiles(fast.said, slow.said) };
}

/**
 * One run at a time: they share the kept checkout. The lock is written whole and then linked to its name, so it never
 * stands without its holder; one whose holder has ended is taken over.
 */
function takeLock(lock) {
  const staged = `${lock}.${process.pid}`;
  fs.writeFileSync(staged, String(process.pid));
  try {
    for (;;) {
      try {
        fs.linkSync(staged, lock);
        break;
      } catch (error) {
        if (error.code !== 'EEXIST') throw error;
      }
      const holder = Number(fs.readFileSync(lock, 'utf8'));
      if (isProcessAlive(holder)) throw new Error(`another gate (pid ${holder}) is running`);
      fs.rmSync(lock, { force: true });
    }
  } finally {
    fs.rmSync(staged, { force: true });
  }
  process.on('exit', () => fs.rmSync(lock, { force: true }));
}

/**
 * A checkout of the commit alone, beside the repository and kept: its dependencies and native test module serve the next
 * run. Every run checks there, never in the working tree, which others edit meanwhile. One a killed run left unusable is made
 * again.
 */
function snapshotOf(head) {
  const common = git(['rev-parse', '--path-format=absolute', '--git-common-dir']).trim();
  const dir = path.resolve(common, '..', '..', '.mixdog-gate-push');
  const gitIn = (cwd, args) => execFileSync('git', args, { cwd, windowsHide: true, stdio: 'ignore' });
  if (fs.existsSync(dir)) {
    const ours = parseWorktreeEntries(git(['worktree', 'list', '--porcelain'])).some(
      (entry) => path.relative(entry.path, dir) === ''
    );
    if (!ours) throw new Error(`${dir} is not a checkout this gate made`);
    try {
      gitIn(dir, ['checkout', '--detach', '--force', head]);
      gitIn(dir, ['clean', '-fdq']);
      return dir;
    } catch (error) {
      console.log(`[gate:local] ${dir} cannot be reused (${error.message.split('\n')[0]}): making it again`);
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }
  // Forced twice: a killed `worktree add` leaves its registration locked.
  gitIn(root, ['worktree', 'add', '-f', '-f', '--detach', dir, head]);
  return dir;
}

/** `npm ci` in the snapshot, when a lockfile changed since its last one. */
async function installSnapshot(dir, children) {
  const installDirs = [...INSTALL_DIRS, 'apps/mobile'];
  const lockfiles = installDirs.map((at) => `HEAD:${path.posix.join(at, 'package-lock.json')}`);
  const locks = git(['-C', dir, 'rev-parse', ...lockfiles]);
  const stamp = path.join(dir, 'node_modules', '.gate-push-locks');
  if (installDirs.every((at) => fs.existsSync(path.join(dir, at, 'node_modules'))) && fs.existsSync(stamp)) {
    if (fs.readFileSync(stamp, 'utf8') === locks) return;
  }
  fs.rmSync(stamp, { force: true });
  await runParallelInstalls(dir, { installDirs, activeChildren: children });
  fs.writeFileSync(stamp, locks);
}

/** One line when the last finished gate of main is red. */
function lastGateOfMain() {
  const gh = (args) => {
    const result = spawnSync('gh', args, { cwd: root, encoding: 'utf8', windowsHide: true, timeout: 30_000 });
    if (result.status !== 0)
      throw new Error((result.stderr || result.error?.message || 'gh failed').trim().split('\n')[0]);
    return JSON.parse(result.stdout);
  };
  try {
    const run = gh([
      'run',
      'list',
      '--workflow',
      'release-gate.yml',
      '--branch',
      'main',
      '--limit',
      '20',
      '--json',
      'databaseId,status,conclusion,headSha',
    ]).find((entry) => entry.status === 'completed' && !['cancelled', 'skipped'].includes(entry.conclusion));
    if (!run || run.conclusion === 'success') return null;
    const failed = gh(['run', 'view', String(run.databaseId), '--json', 'jobs'])
      .jobs.filter((job) => !['success', 'skipped', 'cancelled'].includes(job.conclusion))
      .map((job) => job.name);
    return `WARNING: the last gate of main is red: run ${run.databaseId} (${run.headSha.slice(0, 7)}), failed: ${failed.join(', ')}`;
  } catch (error) {
    return `WARNING: the last gate of main could not be read (${error.message})`;
  }
}

async function main(argv) {
  if (argv.includes('--full')) {
    const full = spawn(
      process.execPath,
      [path.join(root, 'scripts/gate-local.mjs'), ...argv.filter((arg) => arg !== '--full')],
      { cwd: root, stdio: 'inherit', windowsHide: true }
    );
    full.on('error', (error) => {
      console.error(error.message);
      process.exit(1);
    });
    full.on('close', (code) => process.exit(code ?? 1));
    return;
  }
  let baseRef = 'origin/main';
  let listOnly = false;
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--list') listOnly = true;
    else if ((argv[i] === '--base' || argv[i] === '--changed-since') && argv[i + 1]) baseRef = argv[++i];
    else throw new Error(`unknown argument: ${argv[i]}`);
  }
  const started = Date.now();
  const seconds = (since) => `${((Date.now() - since) / 1000).toFixed(1)}s`;
  // The programs running now: an interrupted or abandoned run ends their trees before it ends itself.
  const children = new Set();
  let stopping = false;
  const stop = () => {
    if (stopping) return;
    stopping = true;
    void stopTrackedChildren(children).then(() => process.exit(1));
  };
  for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP', 'SIGBREAK']) process.on(signal, stop);
  if (!process.env.CI) watchOwner(stop, { snapshot: processSnapshot });
  if (!listOnly) {
    takeLock(
      path.join(git(['rev-parse', '--path-format=absolute', '--git-common-dir']).trim(), 'mixdog-gate-push.lock')
    );
    const red = lastGateOfMain();
    if (red) console.log(red);
  }
  const head = git(['rev-parse', 'HEAD']).trim();
  const base = git(['merge-base', baseRef, head]).trim();
  const range = `${base}..${head}`;
  const diff = (...extra) => gitList(['diff', '--no-renames', ...extra, '--name-only', '-z', base, head]);
  const changed = diff();
  if (!changed.length) {
    console.log(`gate:local PASS: nothing committed past ${baseRef}`);
    return;
  }

  const logDir = fs.mkdtempSync(path.join(os.tmpdir(), 'mixdog-gate-push-'));
  const cargoGate = findCargoGateScript();
  // `--list` only reads: it selects from the working tree and leaves the kept checkout alone.
  const since = Date.now();
  const work = listOnly ? root : snapshotOf(head);
  if (listOnly) console.log('[gate:local] listed from the working tree, uncommitted files included');
  else {
    // An install that `stop` ended is no failure of its own.
    await installSnapshot(work, children).catch((error) => {
      if (!stopping) throw error;
    });
    if (stopping) await new Promise(() => {});
    console.log(`[gate:local] checking ${head.slice(0, 7)} alone in ${work}, ready in ${seconds(since)}`);
  }
  const metadata = JSON.parse(
    execFileSync('cargo', ['metadata', '--locked', '--no-deps', '--format-version', '1'], {
      cwd: path.join(work, 'native/core'),
      encoding: 'utf8',
      windowsHide: true,
      maxBuffer: 1 << 28,
    })
  );
  const gate = workflowJobs(work);
  const flags = gatePathFlags(gate, work, base, head, logDir);
  const core = selectCore({ root: work, changed, metadata });
  const crates = readWorkspace({ root: work, metadata });
  const desktop = desktopSelection(work, range);
  const steps = planChecks({
    gate,
    changed,
    flags,
    core,
    crates,
    clippyPackages: [DAEMON, ...clippyDepPackages(metadata, DAEMON)],
    desktop,
    cargoGate,
    range,
    tools: gitList(['ls-tree', '-d', '--name-only', '-z', `${head}:native`]),
    exists: (file) => fs.existsSync(path.join(work, file)),
  });
  console.log(
    `[gate:local] ${head.slice(0, 7)} past ${baseRef} (${base.slice(0, 7)}): ${changed.length} file(s); selected in ${seconds(started)}: ${steps.map((step) => step.name).join(', ')}`
  );
  const skippedNote = [
    `Not checked here: ${notChecked(flags, core, changedCrates(changed, crates), gate).join(', ')}`,
    ...(desktop.unreached.length
      ? [`Changed files of apps/desktop that no test here reaches: ${desktop.unreached.join(', ')}`]
      : []),
  ].join('\n');
  if (listOnly) {
    for (const step of steps) {
      console.log(
        `${step.name}: ${step.shell ?? step.argv?.join(' ') ?? step.bash?.trim().split('\n')[0] ?? '(in process)'}`
      );
    }
    console.log(skippedNote);
    fs.rmSync(logDir, { recursive: true, force: true });
    return;
  }

  const sourceAt = (rev, file) => {
    const result = spawnSync('git', ['show', `${rev}:${file}`], { cwd: root, encoding: 'utf8', windowsHide: true });
    return result.status === 0 ? result.stdout : '';
  };
  // Whether the source of an excepted case names it: a Node case by its title, a Rust one by its function.
  const names = ([kind, file, ...rest], side) => {
    const rev = side === 'base' ? base : head;
    const name = rest.at(-1);
    if (kind !== 'rust') return sourceAt(rev, file).includes(name);
    const args = ['grep', '-qwF', `fn ${name.split('::').at(-1)}`, rev, '--', path.posix.dirname(file)];
    return spawnSync('git', args, { cwd: root, windowsHide: true }).status === 0;
  };
  const at = (file) => path.join(work, file);
  // The commit's own code, as every other check runs.
  const load = (file) => import(pathToFileURL(at(file)));
  const inProcess = {
    'changelog-locales': async () => {
      const { checkCommitFastPreChecks } = await load('scripts/gate-local-clean.mjs');
      const result = checkCommitFastPreChecks({
        commitSha: head,
        changedPaths: changed,
        existingChangedPaths: [],
        repoRoot: root,
      });
      return result.ok ? [] : result.message.split('\n');
    },
    // What the `inventory` job refuses, and what of the last job's verdict can be told without a run.
    'coverage-inventory': async () => {
      const { loadExceptions } = await load('scripts/ci/coverage/exceptions.mjs');
      const { buildInventory } = await load('scripts/ci/coverage/inventory.mjs');
      const { loadPlan } = await load('scripts/ci/coverage/plan.mjs');
      const plan = loadPlan(at('scripts/ci/coverage/plan.json'));
      const tracked = gitList(['ls-tree', '-r', '--name-only', '-z', head]);
      const { manifest, errors } = buildInventory({ root: work, tracked, plan, sha: head });
      if (errors.length) return errors.map((error) => `${error.code}: ${error.path} ${error.message}`);
      return [
        ...slotProblems(gate, manifest.units, plan),
        ...staleExceptions(loadExceptions(plan, at('scripts/ci/coverage/exceptions.json')).exceptions, {
          tracked: new Set(tracked),
          changed,
          names,
        }),
      ];
    },
  };

  // The commit's files with the line ends of a Linux checkout.
  const linuxCheckout = () => {
    const dir = path.join(logDir, 'linux-checkout');
    fs.mkdirSync(dir);
    const paths = ['scripts', '.github/workflows', 'src/runtime/channels/data'];
    git([
      '-c',
      'core.autocrlf=false',
      '-c',
      'core.eol=lf',
      'archive',
      '-o',
      path.join(dir, 'head.tar'),
      head,
      '--',
      ...paths,
    ]);
    execFileSync('tar', ['-xf', 'head.tar'], { cwd: dir, windowsHide: true });
    return dir;
  };

  // Inherited by every process the gate starts.
  os.setPriority(os.constants.priority.PRIORITY_BELOW_NORMAL);
  const run = (step, log) =>
    new Promise((resolve) => {
      const fd = fs.openSync(log, 'w');
      const at = step.linuxCheckout ? linuxCheckout() : work;
      const options = {
        cwd: path.join(at, step.cwd),
        env: {
          ...process.env,
          ...step.env,
          [OWNED_ENV]: '1',
          // The checkouts of one PC share the native test module through this cache.
          MIXDOG_TEST_TSX_CACHE_DIR: defaultTsxCacheDir(root),
        },
        stdio: ['ignore', fd, fd],
        windowsHide: true,
        detached: process.platform !== 'win32',
      };
      let child;
      if (step.shell) child = spawn(step.shell, { ...options, shell: true });
      else if (step.bash) child = spawn(bash, ['--noprofile', '--norc', '-eo', 'pipefail', '-c', step.bash], options);
      else child = spawn(step.argv[0], step.argv.slice(1), options);
      let ended;
      const entry = { child, exited: new Promise((done) => (ended = done)) };
      children.add(entry);
      const finish = (ok) => {
        if (!children.delete(entry)) return;
        fs.closeSync(fd);
        ended();
        resolve(ok);
      };
      // A program that cannot start may report nothing but this.
      child.on('error', (error) => {
        if (children.has(entry)) fs.writeSync(fd, `${error.stack}\n`);
        finish(false);
      });
      child.on('close', (code) => finish(code === 0));
    });
  const failures = [];
  for (const [index, step] of steps.entries()) {
    const since = Date.now();
    const log = path.join(logDir, `${String(index + 1).padStart(2, '0')}-${step.name.replace(/\W+/g, '-')}.log`);
    let names = [];
    let ok;
    try {
      if (inProcess[step.name]) {
        names = await inProcess[step.name]();
        ok = !names.length;
        fs.writeFileSync(log, `${names.join('\n')}\n`);
      } else {
        ok = await run(step, log);
        if (!ok) names = failureNames(fs.readFileSync(log, 'utf8'));
      }
    } catch (error) {
      ok = false;
      names = [error.message];
    }
    // A step ended by `stop` is no result, and nothing starts after it.
    if (stopping) await new Promise(() => {});
    console.log(`[gate:local] ${ok ? 'ok  ' : 'FAIL'} ${step.name} ${seconds(since)}${ok ? '' : `, log: ${log}`}`);
    if (!ok) failures.push(...(names.length ? names : ['see log']).map((name) => `${step.name}: ${name}`));
  }

  console.log(`[gate:local] total ${seconds(started)}; logs: ${logDir}`);
  console.log(skippedNote);
  console.log(
    failures.length
      ? `gate:local FAIL ${head.slice(0, 7)}: ${failures.join('; ')}`
      : `gate:local PASS ${head.slice(0, 7)} (${steps.length} checks)`
  );
  process.exit(failures.length ? 1 : 0);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main(process.argv.slice(2));
