#!/usr/bin/env node
// Local pre-push check. Mirrors the test legs of .github/workflows/release-gate.yml
// (jobs: runtime, runtime-slow, desktop, desktop-tests fast/slow).
// It MUST be updated together with that workflow whenever those commands change.
// Up front it runs the released-section changelog check the desktop fast lane
// asserts (changelog-locales.test.mjs; Deploy's plan adds the Unreleased
// section) and stops if it fails. Everything else runs from one shared pool of
// workers (scripts/lib/gate-scheduler.mjs): every test lane is cut into shards
// of its own files (each run with the lane's own npm script command), and
// desktop typecheck and build:fast run as separate units of the same pool.
// The whole run is at below-normal priority so the desktop stays responsive.
// Not covered locally: runtime-macos, computer-backend (cargo + Linux X11),
// desktop-tests `computer` lane (windows-latest, src/main/computer/ only),
// relay (apps/relay tests), graph (cargo test), patch (cargo test of the
// checked-out engine), browser-import (windows-latest cargo test of the Chrome
// importer against a fetched upstream checkout), mobile-scripts (Python
// unittest). Without --changed-since, every check and leg always runs. With
// --changed-since <ref>, each test lane narrows via scripts/test.mjs (partial
// preflight; never touches .git/mixdog-gate-passes.json). Run
// `npm ci` (root and apps/desktop) first.
// Usage: npm run gate:local [-- --test-concurrency=<workers>] [--changed-since <ref>]
// (MIXDOG_TEST_CONCURRENCY also sets the pool size; default: half the cores, at most 8).
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { readRuns, recordRun, RUN_ENV, testSlowdownLines } from './lib/duration-history.mjs';
import { beginGateRun, endGateRun, gatePassFilePath, resolveGitCommonDir } from './lib/gate-pass-record.mjs';
import {
  DEFAULT_ESTIMATE_MS,
  gateTestBudget,
  measuredFileTimes,
  planShards,
  readTimingHistory,
  runPool,
  saveTimingHistory,
} from './lib/gate-scheduler.mjs';
import { exclusiveTestFiles, FULL_LOG_LABEL, ownedProcesses, processSnapshot } from './lib/run-node-tests.mjs';
import { pruneStaleTempDirs, removeTempDirSync } from './lib/stale-temp.mjs';
import { SUMMARY_TAG } from './lib/test-failure-summary.mjs';
import { OWNED_ENV, watchOwner } from './lib/test-run-owner.mjs';
import { loadShardWeights, weightForFile } from './lib/weighted-shard.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const started = Date.now();
const argv = process.argv.slice(2);
const concurrencyArgs = [];
const extraArgs = [];
for (let i = 0; i < argv.length; i += 1) {
  const arg = argv[i];
  if (arg === '--test-concurrency' || arg.startsWith('--test-concurrency=')) {
    if (concurrencyArgs.length) throw new Error('--test-concurrency may only be passed once');
    concurrencyArgs.push(arg);
    if (arg === '--test-concurrency' && i + 1 < argv.length) concurrencyArgs.push(argv[++i]);
  } else {
    extraArgs.push(arg);
  }
}
const budget = gateTestBudget(concurrencyArgs);
let changedSince = null;
if (extraArgs.length) {
  const { parseArgs } = await import('./test.mjs');
  const parsed = parseArgs(extraArgs);
  if (parsed.changedSince === undefined || extraArgs.length !== (extraArgs[0] === '--changed-since' ? 2 : 1)) {
    throw new Error(`only --changed-since <ref> is supported (got: ${extraArgs.join(' ')})`);
  }
  changedSince = parsed.changedSince;
}
const isPreflight = changedSince !== null;
// Every child is hidden: a gate started without a console of its own would open a window for each.
function gitOutput(args) {
  const result = spawnSync('git', args, { cwd: root, encoding: 'utf8', windowsHide: true });
  return result.status === 0 ? result.stdout.trim() : null;
}
// What this run tests: a pass is recorded only for a full run of a commit checked out clean from start to finish.
const testedHead = gitOutput(['rev-parse', 'HEAD']);
const testedClean = gitOutput(['status', '--porcelain']) === '';
// From here on the commit's earlier pass stands only if this run passes: registering the run withdraws it
// (beginGateRun), and only a passed run records it again (endGateRun), whatever ends this one.
// A changed-scope preflight never touches the pass record, even on failure.
const runPassFile = !isPreflight && testedHead && testedClean ? gatePassFilePath(resolveGitCommonDir(root)) : null;
let runId = null;
if (runPassFile) {
  try {
    runId = beginGateRun(runPassFile, testedHead);
  } catch (error) {
    console.error(`[gate:local] earlier pass of ${testedHead.slice(0, 7)} not withdrawn (${error.message})`);
    process.exit(1);
  }
}
// Inherited by every process the gate starts (Windows and POSIX alike).
os.setPriority(os.constants.priority.PRIORITY_BELOW_NORMAL);
// The units that run: { pid, before, since } around each one's start.
const liveUnits = new Set();
let ownerGone = false;
async function endUnits() {
  ownerGone = true;
  for (const { pid } of ownedProcesses(await processSnapshot(), [...liveUnits], { scratchDir: '' })) {
    try {
      process.kill(pid, 'SIGKILL');
    } catch {
      /* already gone */
    }
  }
  process.exit(1);
}
if (!process.env.CI) watchOwner(() => void endUnits(), { snapshot: processSnapshot });

for (const check of [
  'node scripts/check-changelog-locales.mjs',
  'node scripts/check-machine-paths.mjs',
  'node scripts/ci/coverage/cli.mjs skips --root .',
]) {
  if (spawnSync(check, { cwd: root, stdio: 'inherit', shell: true, windowsHide: true }).status !== 0) {
    console.error(`[gate:local] pre-check failed: ${check}`);
    process.exit(1);
  }
}

const LOG_PREFIX = 'mixdog-gate-local-';
const RESOURCE_PREFIX = 'mixdog-gate-resources-';
pruneStaleTempDirs([LOG_PREFIX, RESOURCE_PREFIX]);
const logDir = fs.mkdtempSync(path.join(os.tmpdir(), LOG_PREFIX));
const resourceDir = fs.mkdtempSync(path.join(os.tmpdir(), RESOURCE_PREFIX));

const commonDir = spawnSync('git', ['rev-parse', '--path-format=absolute', '--git-common-dir'], {
  cwd: root,
  encoding: 'utf8',
  windowsHide: true,
});
const gitCommonDir = commonDir.status === 0 ? commonDir.stdout.trim() : null;
const historyPath = gitCommonDir ? path.join(gitCommonDir, 'mixdog-gate-timings.json') : null;
if (!historyPath) console.warn(`[gate:local] warning: no git common dir, timings not kept: ${commonDir.stderr}`);
const history = historyPath ? readTimingHistory(historyPath) : {};
const measured = {};

// Each test lane runs its package's own npm script command, given shard files
// as filters (scripts/test.mjs), without npm or a shell between: a shell's
// command line could not hold a shard's paths. The script's npm `pre` script
// (desktop's native test module) runs once, before the lane's first shard, and
// a lane whose prerequisite failed runs nothing and fails.
const testLanes = [
  { name: 'runtime', pkg: '.', script: 'test', speed: 'fast' },
  { name: 'runtime-slow', pkg: '.', script: 'test:slow', speed: 'slow' },
  { name: 'desktop-tests-fast', pkg: 'apps/desktop', script: 'test', speed: 'fast' },
  { name: 'desktop-tests-slow', pkg: 'apps/desktop', script: 'test:slow', speed: 'slow' },
].map((lane) => {
  const dir = path.join(root, lane.pkg);
  const scripts = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8')).scripts;
  const command = scripts[lane.script];
  const pre = scripts[`pre${lane.script}`];
  const [program, ...args] = command.split(/\s+/);
  if (program !== 'node')
    throw new Error(`${lane.pkg}/package.json "${lane.script}" must be a node command: ${command}`);
  const listArgs = isPreflight ? [...args, '--changed-since', changedSince, '--list'] : [...args, '--list'];
  const list = spawnSync(process.execPath, listArgs, { cwd: dir, encoding: 'utf8', windowsHide: true });
  if (list.status !== 0)
    throw new Error(`${command} ${isPreflight ? `--changed-since ${changedSince} ` : ''}--list failed: ${list.stderr}`);
  const files = list.stdout
    .split(/\r?\n/)
    .filter(Boolean)
    .map((line) => line.replace(/^\S+\s+/, ''));
  const key = (file) => path.posix.join(lane.pkg, file);
  const weights =
    lane.pkg === 'apps/desktop' ? loadShardWeights('scripts/ci/desktop-shard-weights.json', lane.speed, root) : null;
  return {
    ...lane,
    dir,
    args,
    files,
    listStderr: isPreflight ? list.stderr : '',
    key,
    prerequisite: pre ? { dir, script: `pre${lane.script}`, command: pre } : null,
    estimateOf: (file) =>
      history[key(file)] ?? (weights ? weightForFile(file, weights) : DEFAULT_ESTIMATE_MS[lane.speed]),
  };
});
const lanesByName = new Map(testLanes.map((lane) => [lane.name, lane]));
const commandUnits = [
  // `npm run build` is typecheck && build:fast in sequence. Typecheck emits nothing
  // build:fast reads, and no test lane reads apps/desktop/out, so both share the pool.
  { lane: 'desktop', id: 'desktop.typecheck', cmds: ['npm run typecheck --prefix apps/desktop'] },
  { lane: 'desktop', id: 'desktop.build', cmds: ['npm run build:fast --prefix apps/desktop'] },
  { lane: 'packages', cmds: ['npm run typecheck:packages'] },
].map((unit) => {
  const key = `cmd:${unit.cmds.join(' && ')}`;
  return { ...unit, key, estimate: history[key] ?? DEFAULT_ESTIMATE_MS.command };
});
// A file that declares `// @test-exclusive` runs with no other test beside it (run-node-tests.mjs): not just none of
// its own shard, none of any unit. So each lane's exclusive files are a unit of their own, run one at a time once the
// pool has ended.
for (const lane of testLanes) {
  const declared = new Set(await exclusiveTestFiles(lane.files.map((file) => path.resolve(lane.dir, file))));
  lane.exclusive = lane.files.filter((file) => declared.has(path.resolve(lane.dir, file)));
}
const sharedLanes = testLanes.map((lane) => ({
  ...lane,
  files: lane.files.filter((file) => !lane.exclusive.includes(file)),
}));
const exclusiveUnits = testLanes
  .filter((lane) => lane.exclusive.length)
  .map((lane) => ({
    lane: lane.name,
    files: lane.exclusive,
    estimate: lane.exclusive.reduce((sum, file) => sum + lane.estimateOf(file), 0),
    exclusive: true,
  }));
const units = [...planShards(sharedLanes, budget), ...commandUnits, ...exclusiveUnits];
const laneCounts = new Map();
for (const unit of units) {
  laneCounts.set(unit.lane, (laneCounts.get(unit.lane) ?? 0) + 1);
  unit.id ??= `${unit.lane}.${laneCounts.get(unit.lane)}`;
}
const laneNames = [...laneCounts.keys()];
const laneLog = (name) => path.join(logDir, `${name}.log`);

// Every unit is one worker: a shard runs its files one at a time.
const historyRun = `gate-${started}-${process.pid}`;
const env = {
  ...process.env,
  MIXDOG_TEST_CONCURRENCY: '1',
  [OWNED_ENV]: '1',
  MIXDOG_TEST_OOXML_CACHE_DIR: resourceDir,
  [RUN_ENV]: historyRun,
};
function run(command, args, options, fd) {
  // The gate is about to exit: nothing more starts.
  if (ownerGone) return new Promise(() => {});
  return new Promise((resolve) => {
    const before = Date.now();
    const child = spawn(command, args, { env, ...options, windowsHide: true, stdio: ['ignore', fd, fd] });
    const unit = { pid: child.pid, before, since: Date.now() };
    if (child.pid) liveUnits.add(unit);
    child.on('exit', () => liveUnits.delete(unit));
    child.on('error', (error) => {
      fs.writeSync(fd, `${error.stack}\n`);
      resolve({ code: 1, signal: null });
    });
    child.on('close', (code, signal) => resolve({ code, signal }));
  });
}
const passed = (exit) => exit.code === 0;
const ending = (exit) => (exit.signal ? `signal ${exit.signal}` : `exit code ${exit.code}`);

// Desktop's pretest and pretest:slow are one command: it runs once for both lanes.
const prerequisites = new Map();
function prerequisite({ dir, script, command }) {
  const key = `${dir}\0${command}`;
  if (!prerequisites.has(key)) {
    const label = `npm run ${script} (${path.relative(root, dir) || '.'})`;
    const log = path.join(logDir, `prerequisite-${prerequisites.size + 1}.log`);
    const fd = fs.openSync(log, 'w');
    const begin = Date.now();
    fs.writeSync(fd, `$ ${label}\n`);
    const done = run('npm', ['run', '--silent', script], { cwd: dir, shell: true }, fd).then((exit) => {
      fs.closeSync(fd);
      const ok = passed(exit);
      console.log(
        `[gate:local] ${ok ? 'ok  ' : 'FAIL'} prerequisite ${label} ${((Date.now() - begin) / 1000).toFixed(1)}s${ok ? '' : ` ${ending(exit)}, log: ${log}`}`
      );
      return { exit, label, log };
    });
    prerequisites.set(key, done);
  }
  return prerequisites.get(key);
}

const DEAD_TAIL_LINES = 12;
function deadShardReport(unit, exit, output) {
  if (passed(exit) || output.includes(SUMMARY_TAG)) return '';
  const fullLog = output
    .split(/\r?\n/)
    .find((line) => line.startsWith(FULL_LOG_LABEL))
    ?.slice(FULL_LOG_LABEL.length);
  const tail =
    fullLog && fs.existsSync(fullLog)
      ? fs.readFileSync(fullLog, 'utf8').trimEnd().split(/\r?\n/).slice(-DEAD_TAIL_LINES)
      : [];
  return [
    `${SUMMARY_TAG} RUN FAILED: ${unit.id} runner ended by ${ending(exit)} before its failure summary (killed from outside or crashed)`,
    `${SUMMARY_TAG} last ${tail.length} line(s) of ${fullLog ?? 'its full test log (never named)'}:`,
    ...tail.map((line) => `    ${line}`),
    '',
  ].join('\n');
}

const TIMING_REPORTER = new URL('./lib/gate-timing-reporter.mjs', import.meta.url).href;
async function runShard(unit, fd) {
  const lane = lanesByName.get(unit.lane);
  if (lane.prerequisite) {
    const prepared = await prerequisite(lane.prerequisite);
    if (!passed(prepared.exit)) {
      fs.writeSync(
        fd,
        `${SUMMARY_TAG} RUN FAILED: ${unit.id} not run: its prerequisite ${prepared.label} ended by ${ending(prepared.exit)} (${prepared.log})\n`
      );
      return prepared.exit;
    }
    unit.start = Date.now();
  }
  const timings = path.join(logDir, `${unit.id}.timings.jsonl`);
  const args = [...lane.args, `--test-reporter=${TIMING_REPORTER}`, `--test-reporter-destination=${timings}`];
  fs.writeSync(fd, `\n$ (${lane.pkg}) node ${[...args, ...unit.files].join(' ')}\n`);
  const exit = await run(
    process.execPath,
    [...args, ...unit.files],
    {
      cwd: lane.dir,
      env: { ...env, MIXDOG_GATE_BUNDLE_CACHE_DIR: path.join(resourceDir, 'bundle-cache') },
    },
    fd
  );
  const reported = Object.fromEntries(
    (fs.existsSync(timings) ? fs.readFileSync(timings, 'utf8') : '')
      .split('\n')
      .filter(Boolean)
      .map((line) => {
        const { file, ms } = JSON.parse(line);
        return [file, ms];
      })
  );
  fs.rmSync(timings, { force: true });
  for (const [file, ms] of Object.entries(measuredFileTimes(unit.files, reported, Date.now() - unit.start))) {
    measured[lane.key(file)] = Math.round(ms);
  }
  return exit;
}

// The exit of the first command that failed, else of the last one.
async function runCommands(unit, fd) {
  let exit = { code: 0, signal: null };
  for (const cmd of unit.cmds) {
    fs.writeSync(fd, `\n$ ${cmd}\n`);
    exit = await run(cmd, [], { cwd: root, shell: true }, fd);
    if (!passed(exit)) break;
  }
  measured[unit.key] = Date.now() - unit.start;
  return exit;
}

let finished = 0;
async function runUnit(unit) {
  const part = path.join(logDir, `${unit.id}.part.log`);
  const fd = fs.openSync(part, 'w');
  unit.start = Date.now();
  let exit = { code: 1, signal: null };
  let dead = '';
  try {
    exit = await (unit.files ? runShard(unit, fd) : runCommands(unit, fd));
    if (unit.files) {
      dead = deadShardReport(unit, exit, fs.readFileSync(part, 'utf8'));
      if (dead) fs.writeSync(fd, `\n${dead}`);
    }
  } finally {
    fs.closeSync(fd);
    unit.end = Date.now();
    fs.appendFileSync(laneLog(unit.lane), fs.readFileSync(part));
    fs.rmSync(part);
  }
  const ok = passed(exit);
  console.log(
    `[gate:local] ${ok ? 'ok  ' : 'FAIL'} ${unit.id} ${((unit.end - unit.start) / 1000).toFixed(1)}s (${++finished}/${units.length})${ok ? '' : ` ${ending(exit)}`}`
  );
  if (dead) process.stdout.write(dead);
  return ok;
}

const selectedTests = testLanes.reduce((sum, lane) => sum + lane.files.length, 0);
if (isPreflight) {
  console.log(
    `[gate:local] preflight (--changed-since ${changedSince}): partial run (${selectedTests} selected test file(s)); does not touch or record a full pass`
  );
}
console.log(
  `[gate:local] ${units.length} units on ${budget} workers at below-normal priority; timings: ${historyPath}; logs: ${logDir}`
);
let notStarted = [];
try {
  notStarted = await runPool(
    units.filter((unit) => !unit.exclusive),
    budget,
    runUnit
  );
  notStarted = notStarted.length ? [...notStarted, ...exclusiveUnits] : await runPool(exclusiveUnits, 1, runUnit);
} finally {
  removeTempDirSync(resourceDir);
  // The next run plans from these; work this run did not reach keeps its old time.
  const keys = [...testLanes.flatMap((lane) => lane.files.map(lane.key)), ...commandUnits.map((unit) => unit.key)];
  const next = Object.fromEntries(
    keys
      .filter((key) => (measured[key] ?? history[key]) !== undefined)
      .map((key) => [key, measured[key] ?? history[key]])
  );
  const saveError = historyPath && saveTimingHistory(historyPath, isPreflight ? { ...history, ...measured } : next);
  if (saveError) console.warn(`[gate:local] warning: timings not saved (${saveError.message})`);
}

// The shards recorded their files under this run (run-node-tests.mjs); the build and type checks join the root package's.
try {
  const suite = !isPreflight && units.every((unit) => unit.ok) ? 'gate:local' : undefined;
  const commands = commandUnits.filter((unit) => unit.ok).map((unit) => [unit.key, [measured[unit.key], null]]);
  for (const [pkg, files] of [
    ['.', Object.fromEntries(commands)],
    ['apps/desktop', {}],
  ]) {
    const dir = path.join(root, pkg);
    await recordRun({ run: historyRun, suite, files }, dir);
    for (const line of testSlowdownLines(await readRuns(historyRun, dir))) console.log(line);
  }
} catch (error) {
  console.warn(`[gate:local] warning: durations not compared (${error.message})`);
}

console.log(
  isPreflight ? '\n=== gate:local preflight summary (partial; NOT a full pass) ===' : '\n=== gate:local summary ==='
);
for (const name of laneNames) {
  const laneUnits = units.filter((unit) => unit.lane === name);
  const ran = laneUnits.filter((unit) => unit.end);
  const status = ran.some((unit) => !unit.ok) ? 'FAIL' : ran.length < laneUnits.length ? 'NOT RUN' : 'PASS';
  const span = ran.length ? Math.max(...ran.map((u) => u.end)) - Math.min(...ran.map((u) => u.start)) : 0;
  const work = ran.reduce((sum, unit) => sum + unit.end - unit.start, 0);
  console.log(
    `${status}  ${name}  ${(span / 1000).toFixed(1)}s (${(work / 1000).toFixed(1)}s worker time, ${ran.length}/${laneUnits.length} units)  ${laneLog(name)}`
  );
  if (status !== 'FAIL') continue;
  const lines = fs
    .readFileSync(laneLog(name), 'utf8')
    .split(/\r?\n/)
    .filter((l) => /\[failure-summary\] (?:RUN FAILED|HUNG|FAILED|FLAKY)/.test(l));
  for (const l of lines) console.log(`    ${l}`);
}
if (isPreflight) {
  for (const lane of testLanes) {
    if (!lane.files.length) console.log(`SKIP  ${lane.name}  0 selected test file(s)`);
  }
  if (!selectedTests) {
    console.log(
      `WARNING: 0 fast/slow test files selected for --changed-since ${changedSince} (only pre-checks and build/type checks ran)`
    );
  }
  for (const lane of testLanes) {
    if (!lane.listStderr) continue;
    const text = `[gate:local] ${lane.name} (--changed-since ${changedSince}):\n${lane.listStderr}${lane.listStderr.endsWith('\n') ? '' : '\n'}`;
    await new Promise((resolve) => process.stderr.write(text, () => resolve()));
  }
  console.log(
    'Preflight scope limit: only fast/slow tests reachable via relative imports, literal file URLs, or // @test-input ran (import type is erased).'
  );
}
if (notStarted.length)
  console.log(
    `Stopped after a failed ${units.find((u) => u.stopOnFail && u.ok === false).lane} check: ${notStarted.length} unit(s) not run`
  );
console.log(
  'Not covered locally: runtime-macos, computer-backend, desktop-tests computer lane (Windows-only), relay, graph, patch, browser-import, mobile-scripts'
);
const durationMs = Date.now() - started;
console.log(`Total: ${(durationMs / 1000).toFixed(1)}s`);
const allPassed = units.every((unit) => unit.ok);
if (isPreflight) {
  console.log(`Result: ${allPassed ? 'PREFLIGHT PASS (partial; NOT a full pass)' : 'PREFLIGHT FAIL'}`);
  console.log('Pass record: untouched (changed-scope preflight; never writes or withdraws a full pass).');
}
if (runId) {
  let passed = allPassed;
  if (allPassed) {
    const sha = gitOutput(['rev-parse', 'HEAD']);
    const clean = gitOutput(['status', '--porcelain']) === '';
    if (sha !== testedHead) {
      passed = false;
      console.log(
        `[gate:local] HEAD moved from ${testedHead.slice(0, 7)} to ${sha?.slice(0, 7)} during the run; pass not recorded`
      );
    } else if (!clean) {
      passed = false;
      console.log(`[gate:local] working tree was dirty during the run; pass not recorded for ${sha.slice(0, 7)}`);
    }
  }
  try {
    const outcome = endGateRun(runPassFile, runId, { passed, durationMs });
    if (outcome.recorded) console.log(`[gate:local] recorded pass for ${testedHead.slice(0, 7)} in ${runPassFile}`);
    else if (passed) console.warn(`[gate:local] warning: pass not recorded (${outcome.reason})`);
  } catch (error) {
    console.warn(`[gate:local] warning: run not closed in ${runPassFile} (${error.message}); no pass recorded`);
  }
}
process.exitCode = allPassed ? 0 : 1;
