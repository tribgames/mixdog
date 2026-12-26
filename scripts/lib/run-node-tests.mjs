import { spawn } from 'node:child_process';
import { appendFile, mkdir, mkdtemp, readdir, readFile, realpath, rename, rm, stat, writeFile } from 'node:fs/promises';
import { availableParallelism, constants, getPriority, setPriority, tmpdir } from 'node:os';
import { dirname, join, relative } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { readRuns, recordRun, RUN_ENV, testSlowdownLines } from './duration-history.mjs';
import { namedFiles, splitOptionArgs } from './explicit-test-files.mjs';
import { pruneStaleTempDirs } from './stale-temp.mjs';
import { startBrowserPool } from './test-browser-pool.mjs';
import { FAILURE_RECORDS_ENV, spawnLedgerPath, TOTALS_ENV } from './test-failure-records.mjs';
import { classifyRerunOutcomes, formatFailureSummary } from './test-failure-summary.mjs';
import { openPlaces, placeKind, sharesMachine } from './test-places.mjs';
import { watchOwner } from './test-run-owner.mjs';
import { DURATIONS_ENV, slowestFiles } from './test-timing-reporter.mjs';

const SUMMARY_REPORTER = new URL('./test-summary-reporter.mjs', import.meta.url).href;
const SPAWN_LEDGER = new URL('./test-spawn-ledger.mjs', import.meta.url).href;

// Windows caps a command line at 32767 characters (CreateProcess); POSIX caps argv+env at ARG_MAX.
export const ARG_BUDGET = process.platform === 'win32' ? 30_000 : 1_000_000;

const HEAP_FLAG = /^--(?:max-old-space-size|max-semi-space-size)=\d+$/;

// An argument costs its own characters plus the separator and its quotes.
const argCost = (arg) => arg.length + 3;

const TEST_LOG_PREFIX = 'mixdog-test-output-';
const TEST_FAILURES_PREFIX = 'mixdog-test-failures-';
const TEST_SCRATCH_PREFIX = 'mixdog-test-scratch-';
export const RUNNER_TEMP_PREFIXES = [TEST_LOG_PREFIX, TEST_FAILURES_PREFIX, TEST_SCRATCH_PREFIX];
// Printed first by every run; the local gate finds a dead unit's log by it.
export const FULL_LOG_LABEL = 'Full test log: ';

// Batches keep the file order Node was given; a single path larger than the
// budget still gets its own batch rather than being dropped. An empty list
// stays one batch: Node's own discovery is what an argument-less run means.
export function chunkFileArgs(fileArgs, budget) {
  const chunks = [[]];
  let cost = 0;
  for (const file of fileArgs) {
    const current = chunks.at(-1);
    if (current.length > 0 && cost + argCost(file) > budget) {
      chunks.push([file]);
      cost = argCost(file);
      continue;
    }
    current.push(file);
    cost += argCost(file);
  }
  return chunks;
}

// Distributes files round-robin across the minimum batch count that fits `budget`
// so heavy directories spread evenly across overlapped batches instead of clustering
// in one tail; falls back to chunkFileArgs if uneven path lengths overflow a bucket.
// An argv carrying any option keeps its order: which following argument an option takes is Node's to say.
export function balanceFileBatches(fileArgs, budget) {
  const greedy = chunkFileArgs(fileArgs, budget);
  if (greedy.length <= 1 || fileArgs.some((arg) => String(arg).startsWith('-'))) return greedy;
  const count = greedy.length;
  const balanced = Array.from({ length: count }, () => []);
  const costs = new Array(count).fill(0);
  for (let index = 0; index < fileArgs.length; index += 1) {
    const slot = index % count;
    balanced[slot].push(fileArgs[index]);
    costs[slot] += argCost(fileArgs[index]);
  }
  if (costs.some((total, slot) => balanced[slot].length > 1 && total > budget)) return greedy;
  return balanced;
}

const isValidDuration = (value) => typeof value === 'number' && Number.isFinite(value) && value >= 0;

// Node runs the files of one `node --test` in path order, so a long file late in the alphabet held a lane's last
// minutes alone, and queues split ahead of time idled a slot whenever a recorded time was off. Once earlier runs
// recorded a file's time, the files are ordered heaviest-first and `slots` workers each take the next file when their
// last one ends (one `node --test` per file); a file without a valid non-negative record (new, renamed) weighs the
// median of the recorded ones. Null while no file has a record, when every file already has a slot of its own, or when
// an option appears among the file arguments.
export function durationOrder(fileArgs, durations, slots) {
  if (slots < 2 || fileArgs.length <= slots || fileArgs.some((arg) => String(arg).startsWith('-'))) return null;
  if (!durations || typeof durations !== 'object' || Array.isArray(durations)) return null;
  const recorded = fileArgs
    .map((file) => durations[file])
    .filter(isValidDuration)
    .sort((a, b) => a - b);
  if (recorded.length === 0) return null;
  const fallback = recorded[Math.floor(recorded.length / 2)];
  const weightOf = (file) => (isValidDuration(durations[file]) ? durations[file] : fallback);
  return [...fileArgs].sort((a, b) => weightOf(b) - weightOf(a));
}

// Per invoking package, the time of each file's last run (scripts/lib/test-timing-reporter.mjs).
const DURATIONS_STORE = join('node_modules', '.cache', 'mixdog-test-durations.json');

// Only a queue balance hint: a store another run is writing, or one damaged, orders nothing.
async function readDurations() {
  try {
    const parsed = JSON.parse(await readFile(DURATIONS_STORE, 'utf8'));
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : {};
  } catch {
    return {};
  }
}

const durationsPath = (recordsPath) => `${recordsPath}.durations.json`;

// What the run's reporters measured: { file: ms }.
async function measuredDurations(failureDir, prefix = '') {
  const measured = {};
  for (const name of await readdir(failureDir)) {
    if (!name.startsWith(prefix) || !name.endsWith('.durations.json')) continue;
    const parsed = JSON.parse(await readFile(join(failureDir, name), 'utf8'));
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      for (const [file, ms] of Object.entries(parsed)) {
        if (isValidDuration(ms)) measured[file] = ms;
      }
    }
  }
  return measured;
}

// Merges them into the store; a package without node_modules keeps none.
async function storeDurations(measured) {
  if (!(await stat('node_modules').catch(() => null))) return;
  if (Object.keys(measured).length === 0) return;
  const existing = Object.fromEntries(Object.entries(await readDurations()).filter(([, ms]) => isValidDuration(ms)));
  await mkdir(dirname(DURATIONS_STORE), { recursive: true });
  const temporary = `${DURATIONS_STORE}.${process.pid}.tmp`;
  await writeFile(temporary, JSON.stringify({ ...existing, ...measured }));
  await rename(temporary, DURATIONS_STORE).catch(async (error) => {
    await rm(temporary, { force: true });
    throw error;
  });
}

// A run of part of a file's tests, or one that collects coverage, says nothing about the file's normal time.
const PARTIAL_FILE_FLAG = /^--test-(?:name-pattern|skip-pattern|only)\b/;
const NAME_PATTERN_FLAG = /^--test-name-pattern\b/;

// Adds the run to the package's history and says what has become slower. A failed file's time is not its normal one.
async function reportSlowdown(measured, { failureDir, failures, suite }) {
  const failed = new Set(failures.map((record) => record.file));
  const cpu = {};
  for (const name of await readdir(failureDir)) {
    if (!name.endsWith('.cpu')) continue;
    for (const line of (await readFile(join(failureDir, name), 'utf8')).split('\n').filter(Boolean)) {
      const entry = JSON.parse(line);
      cpu[entry.file] = entry.cpu;
    }
  }
  const files = Object.fromEntries(
    Object.entries(measured)
      .filter(([file]) => !failed.has(file))
      .map(([file, ms]) => [file, [ms, cpu[file] ?? null]])
  );
  const gateRun = process.env[RUN_ENV];
  const run = gateRun || `${Date.now()}-${process.pid}`;
  await recordRun({ run, ...(suite && failed.size === 0 ? { suite } : {}), files });
  if (!gateRun) for (const line of testSlowdownLines(await readRuns(run))) console.log(line);
}

const positiveInt = (value) => {
  const n = Number(value);
  return Number.isInteger(n) && n > 0 ? n : null;
};

// `node --test` defaults to availableParallelism()-1 file processes. Precedence:
// an explicit --test-concurrency flag, then MIXDOG_TEST_CONCURRENCY; with
// neither, Node's default (cores-1) stands. Returns the flag to add, or null.
export function testConcurrencyArg(nodeArgs, env = process.env) {
  if (nodeArgs.some(concurrencyFlag)) return null;
  const explicit = positiveInt(env.MIXDOG_TEST_CONCURRENCY);
  return explicit ? `--test-concurrency=${explicit}` : null;
}

// A --test-timeout flag wins, then MIXDOG_TEST_TIMEOUT_MS (0 turns the bound off), then the
// caller's default. Returns the flag to add, or null.
export function testTimeoutArg(nodeArgs, env = process.env, defaultMs = DEFAULT_TEST_TIMEOUT_MS) {
  if (nodeArgs.some((arg) => arg === '--test-timeout' || arg.startsWith('--test-timeout='))) return null;
  const raw = env.MIXDOG_TEST_TIMEOUT_MS;
  if (raw !== undefined && String(raw).trim() === '0') return null;
  const ms = positiveInt(raw) ?? defaultMs;
  return ms ? `--test-timeout=${ms}` : null;
}

const concurrencyFlag = (arg) => arg === '--test-concurrency' || arg.startsWith('--test-concurrency=');
const shardFlag = (arg) => arg === '--test-shard' || arg.startsWith('--test-shard=');

// A single named file runs on its own as before the pool existed; sharing only helps across multiple files.
export function shouldStartBrowserPool(fileArgs) {
  return splitOptionArgs(fileArgs).positional.length !== 1;
}

// The file-process count a run was given (flag or env), else Node's default.
function concurrencyOf(runArgs, fileArgs) {
  const args = [...runArgs, ...fileArgs];
  const index = args.findIndex(concurrencyFlag);
  let value = null;
  if (index >= 0) value = positiveInt(args[index].includes('=') ? args[index].split('=')[1] : args[index + 1]);
  return value ?? Math.max(1, availableParallelism() - 1);
}

function withoutConcurrency(args) {
  return args.filter((arg, i) => !concurrencyFlag(arg) && !(i > 0 && args[i - 1] === '--test-concurrency'));
}

// What keeps a test process off the signed-in user's machine state.
export function testIsolationEnv(scratchDir) {
  return {
    TEMP: scratchDir,
    TMP: scratchDir,
    TMPDIR: scratchDir,
    MIXDOG_TEST_FRESH_TMP: '1',
    // A fixture must never write into the signed-in app's data (~/.mixdog):
    // schedule/webhook logs, design-library bindings and the like resolve the
    // default data dir. The desktop preload already does this per process.
    MIXDOG_DATA_DIR: join(scratchDir, 'data'),
    // Config writes back the data dir up beside the home (~/.mixdog/backups),
    // not inside it, so the private data dir alone leaves them in the real one.
    MIXDOG_USER_DATA_BACKUP_ROOT: join(scratchDir, 'backups'),
    // Any session a test composes would otherwise read the real home's
    // AGENTS.md / CLAUDE.md whenever the stored setting is on; tests that
    // exercise the feature clear this and pass their own home.
    MIXDOG_BOOT_INSTRUCTION_FILES: '0',
  };
}

export const DEFAULT_TEST_TIMEOUT_MS = 120_000;
export const LONG_TEST_TIMEOUT_MS = 600_000;

/** Per-file timeout default for explicitly named files: a `.slow`/`.live`/
 *  `.electron` test file keeps its lane's long bound (scripts/test.mjs laneOf)
 *  even when run outside the lane runner. */
export function explicitFilesTimeoutMs(fileArgs) {
  return fileArgs.some((arg) => /\.(slow|live|electron)\.test\.mjs$/.test(String(arg)))
    ? LONG_TEST_TIMEOUT_MS
    : DEFAULT_TEST_TIMEOUT_MS;
}

// A batch that has not exited by then is killed with its process tree and
// fails the run; MIXDOG_TEST_BATCH_TIMEOUT_MS overrides the default.
const DEFAULT_BATCH_TIMEOUT_MS = 60 * 60 * 1000;
const minutes = (ms) => Number((ms / 60_000).toFixed(2));

// Runs a helper command to completion and returns its stdout.
function capture(command, args) {
  return new Promise((resolve) => {
    const child = spawn(command, args, { stdio: ['ignore', 'pipe', 'ignore'], windowsHide: true });
    let out = '';
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      out += chunk;
    });
    child.on('error', (error) => {
      console.error(`${command} failed: ${error.message}`);
      resolve('');
    });
    child.on('close', () => resolve(out));
  });
}

async function loadKillProcessTrees() {
  const { killProcessTrees } = await import('../../src/runtime/agent/orchestrator/mcp/child-tree.mjs');
  return killProcessTrees;
}

async function killTree(pid) {
  if (process.platform === 'win32') {
    await (await loadKillProcessTrees())([pid]);
    return;
  }
  for (const target of [-pid, pid]) {
    try {
      process.kill(target, 'SIGKILL');
    } catch {
      /* already gone */
    }
  }
}

// Every live process: { pid, ppid, created (epoch ms), exe ('' when unknown) }.
// POSIX ps only reports elapsed seconds, so its creation times are ±1 s.
export async function processSnapshot() {
  if (process.platform === 'win32') {
    const out = await capture('powershell', [
      '-NoProfile',
      '-NonInteractive',
      '-Command',
      "Get-CimInstance Win32_Process | Where-Object CreationDate | ForEach-Object { '{0} {1} {2} {3}' -f $_.ProcessId, $_.ParentProcessId, ([DateTimeOffset]$_.CreationDate).ToUnixTimeMilliseconds(), $_.ExecutablePath }",
    ]);
    return out
      .split(/\r?\n/)
      .filter(Boolean)
      .map((line) => {
        const [pid, ppid, created, ...exe] = line.split(' ');
        return { pid: Number(pid), ppid: Number(ppid), created: Number(created), exe: exe.join(' ') };
      });
  }
  const now = Date.now();
  const out = await capture('ps', ['-A', '-o', 'pid=,ppid=,etime=']);
  return out
    .split('\n')
    .map((line) => line.trim().split(/\s+/))
    .filter((fields) => fields.length === 3)
    .map(([pid, ppid, etime]) => {
      // [[dd-]hh:]mm:ss
      const [days, clock] = etime.includes('-') ? etime.split('-') : ['0', etime];
      const seconds = clock.split(':').reduce((total, part) => total * 60 + Number(part), Number(days) * 86_400);
      return { pid: Number(pid), ppid: Number(ppid), created: now - seconds * 1000, exe: '' };
    });
}

// Windows reports creation to the microsecond; POSIX ps only whole elapsed seconds.
// Windows reuses a freed pid within milliseconds, so a 2 s window there claimed another run's process.
const clockSlackMs = (platform) => (platform === 'win32' ? 50 : 2000);

// The processes a run owns: live anchors, the orphans of exited anchors, every descendant, and anything
// executing from scratchDir. An anchor is { pid, before, since, exited? }: the clock around its spawn
// and when its exit was seen. A pid alone never identifies a process: a live holder was created within
// the anchor's spawn, an orphan while its anchor lived, a descendant after its parent.
export function ownedProcesses(snapshot, anchors, { scratchDir, platform = process.platform }) {
  const slack = clockSlackMs(platform);
  const byPid = new Map(snapshot.map((entry) => [entry.pid, entry]));
  const childrenOf = new Map();
  for (const entry of snapshot) childrenOf.set(entry.ppid, [...(childrenOf.get(entry.ppid) ?? []), entry]);
  const owned = new Map();
  const queue = [];
  const claim = (entry) => {
    if (entry.pid === process.pid || owned.has(entry.pid)) return;
    owned.set(entry.pid, entry);
    queue.push(entry);
  };
  for (const { pid, before, since, exited } of anchors) {
    const holder = byPid.get(pid);
    if (holder && exited === undefined && holder.created >= before - slack && holder.created <= since + slack) {
      claim(holder);
      continue;
    }
    for (const orphan of childrenOf.get(pid) ?? []) {
      if (
        orphan.created >= before - slack &&
        orphan.created <= (exited ?? Number.POSITIVE_INFINITY) + slack &&
        (!holder || orphan.created < holder.created)
      )
        claim(orphan);
    }
  }
  const fold = (path) => (platform === 'win32' ? path.toLowerCase() : path);
  // An empty scratchDir skips the sweep: batches running side by side share
  // one scratch root, so one batch's exit must not claim its peers' processes.
  const scratchPrefix = scratchDir ? fold(join(scratchDir, '/')) : null;
  if (scratchPrefix)
    for (const entry of snapshot) if (entry.exe && fold(entry.exe).startsWith(scratchPrefix)) claim(entry);
  while (queue.length > 0) {
    const parent = queue.pop();
    for (const entry of childrenOf.get(parent.pid) ?? []) {
      if (entry.created >= parent.created - slack) claim(entry);
    }
  }
  return [...owned.values()];
}

// One anchor per recorded spawn (scripts/lib/test-spawn-ledger.mjs): its
// "<pid> <before> <since>" line, with "<exited>" from the line that repeats
// it once the exit was seen.
async function readSpawnLedger(path) {
  const text = await readFile(path, 'utf8').catch(() => '');
  const spawns = new Map();
  for (const line of text.split('\n').filter(Boolean)) {
    const [pid, before, since, exited] = line.split(' ').map(Number);
    const key = `${pid} ${before} ${since}`;
    spawns.set(key, { ...(spawns.get(key) ?? { pid, before, since }), ...(exited ? { exited } : {}) });
  }
  return [...spawns.values()];
}

export function shouldReapLeftovers({ cleanExit, recordedCount }) {
  return !cleanExit || recordedCount > 0;
}

// A process a test leaves running must not outlive its batch: it can hold a
// port, a database, or files in the scratch root the run removes at the end.
// `batch` is the batch's own anchor, its exit already seen.
async function reapLeftovers(child, { batch, ledger, scratchDir, cleanExit = false }) {
  // The batch itself has exited: only its process group can remain.
  if (process.platform !== 'win32' && child.pid) {
    try {
      process.kill(-child.pid, 'SIGKILL');
    } catch {
      /* the group is empty */
    }
  }
  const recorded = await readSpawnLedger(ledger);
  if (!shouldReapLeftovers({ cleanExit, recordedCount: recorded.length })) return false;
  const anchors = [...(child.pid ? [batch] : []), ...recorded];
  await killOwned(anchors, { scratchDir });
  return true;
}

async function killOwned(anchors, { scratchDir }) {
  // Every owned process ran when the snapshot was taken.
  const snapshotAt = Date.now();
  const leftovers = ownedProcesses(await processSnapshot(), anchors, { scratchDir });
  if (leftovers.length === 0) return;
  const pids = leftovers.map((entry) => entry.pid);
  console.error(`Killing ${pids.length} process(es) a test left running: ${pids.join(' ')}`);
  if (process.platform === 'win32') {
    await (await loadKillProcessTrees())(pids, { aliveAt: snapshotAt });
    return;
  }
  for (const pid of pids) {
    try {
      process.kill(pid, 'SIGKILL');
    } catch {
      /* already gone */
    }
  }
}

// Every process the run starts inherits the runner's priority, but Chrome gives its pages and its GPU process a higher
// one of their own; only a job object holds them down. The desktop package has the binding and the browser tests.
async function runBelowNormal(files) {
  const { PRIORITY_BELOW_NORMAL } = constants.priority;
  if (getPriority() < PRIORITY_BELOW_NORMAL) setPriority(PRIORITY_BELOW_NORMAL);
  if (process.platform !== 'win32' || placeKind(files) !== 'heavy') return;
  try {
    const { createProcessGroup } = await import('../../apps/desktop/scripts/dev-isolated-job.mjs');
    if (!createProcessGroup({ belowNormal: true }).assign(process.pid)) throw new Error('the job refused the runner');
  } catch (error) {
    if (error.code !== 'MODULE_NOT_FOUND') console.error(`Browsers keep their own priority: ${error.message}`);
  }
}

// Resolves { code, hung, pid } once the batch exited and its leftovers are gone.
// `scratchDir` '' = leave the scratch-root sweep to the caller (side-by-side batches).
function spawnBatch(args, env, { files, ledger, scratchDir, timeoutMs, activePids, isInterrupted }) {
  if (isInterrupted?.()) {
    return Promise.resolve({ code: 1, hung: '', pid: undefined, batch: null, reaped: false });
  }
  return new Promise((resolve) => {
    const before = Date.now();
    const child = spawn(process.execPath, args, { stdio: 'inherit', env, detached: process.platform !== 'win32' });
    const since = Date.now();
    if (child.pid) activePids?.add(child.pid);
    let hung = '';
    const watchdog = setTimeout(() => {
      hung = `hung after ${minutes(timeoutMs)} min: ${files.join(' ') || '(discovered files)'}`;
      console.error(`Test batch ${hung}; killing its process tree`);
      void killTree(child.pid);
    }, timeoutMs);
    const settle = async (code) => {
      const batch = { pid: child.pid, before, since, exited: Date.now() };
      clearTimeout(watchdog);
      if (child.pid) activePids?.delete(child.pid);
      const cleanExit = !hung && code === 0;
      const reaped = await reapLeftovers(child, { batch, ledger, scratchDir, cleanExit });
      resolve({ code: hung ? 1 : code, hung, pid: child.pid, batch, reaped });
    };
    child.on('error', (error) => {
      console.error(error);
      void settle(1);
    });
    child.on('exit', (code, signal) => void settle(code ?? (signal ? 1 : 0)));
  });
}

// rm's own maxRetries re-walks the tree on every nested retry, so one held
// file a few directories down multiplied its delay into hours. Each pass here
// is a single bounded walk.
async function removeTempDir(dir, { onBusy } = {}) {
  let reapedOnBusy = false;
  for (let attempt = 1; ; attempt += 1) {
    try {
      await rm(dir, { recursive: true, force: true });
      return;
    } catch (error) {
      if (!reapedOnBusy && onBusy && (error.code === 'EBUSY' || error.code === 'EPERM')) {
        reapedOnBusy = true;
        await onBusy();
        continue;
      }
      if (attempt === 5) {
        console.error(`Test temp dir left behind (${error.code}): ${dir}`);
        return;
      }
      await delay(200 * attempt);
    }
  }
}

// The failure reporter writes one JSON line per failed test; a spawn that
// died before Node opened its destination leaves no file at all.
async function readFailureRecords(path) {
  const text = await readFile(path, 'utf8').catch(() => '');
  return text
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line));
}

// `coverage`: every batch inherits one fresh NODE_V8_COVERAGE directory, folded into a single artifact.
// `rerunFailed` (0 = off): re-runs the failed files up to n times to name the flaky tests (failed, then
// passed); the run keeps the first attempt's exit status.
// `testTimeoutMs`: the per-file --test-timeout default (see testTimeoutArg).
// `durationHints` fills gaps in `orderByDuration`'s local timings on a fresh runner.
// `suite`: the name of the whole lane this run is, whose total time is then compared with its earlier runs.
export async function runNodeTests(nodeArgs, fileArgs, options = {}) {
  pruneStaleTempDirs(RUNNER_TEMP_PREFIXES);
  const outputDir = await mkdtemp(join(tmpdir(), TEST_LOG_PREFIX));
  const logPath = join(outputDir, 'full.log');
  console.error(`${FULL_LOG_LABEL}${logPath}`);
  // Failure records live outside the log directory: the log directory holds
  // exactly one merged log, and these records are an internal artifact.
  const failureDir = await mkdtemp(join(tmpdir(), TEST_FAILURES_PREFIX));
  // macOS aliases /var to /private/var, and child tools report the resolved cwd.
  const scratchDir = await realpath(await mkdtemp(join(tmpdir(), TEST_SCRATCH_PREFIX)));
  const batchAnchors = [];
  const activePids = new Set();
  let status = 1;
  let pool = null;
  let places = null;
  let stopWatching = null;
  let interrupted = null;
  const signals = process.platform === 'win32' ? ['SIGINT', 'SIGTERM', 'SIGBREAK'] : ['SIGINT', 'SIGTERM'];
  const onSignal = (signal) => {
    const code = signal === 'SIGINT' || signal === 'SIGBREAK' ? 130 : signal === 'SIGHUP' ? 129 : 143;
    if (interrupted !== null) {
      // Second signal: exit immediately; pooled Chromes still exit via --remote-debugging-pipe.
      process.exit(code);
    }
    interrupted = code;
    process.exitCode = code;
    void pool?.close();
    places?.stop();
    for (const pid of activePids) {
      if (process.platform === 'win32') void killTree(pid);
      else {
        try {
          process.kill(-pid, signal);
        } catch {
          /* already gone */
        }
      }
    }
  };
  const isInterrupted = () => interrupted !== null;
  for (const signal of signals) process.on(signal, onSignal);
  try {
    if (sharesMachine()) {
      await runBelowNormal(fileArgs);
      const onGone = () => {
        console.error('Whoever started this test run is gone: ending it');
        onSignal('SIGHUP');
      };
      stopWatching = watchOwner(onGone, { snapshot: processSnapshot });
      places = await openPlaces();
    }
    if (!isInterrupted() && shouldStartBrowserPool(fileArgs)) {
      pool = await startBrowserPool({ profileRoot: join(scratchDir, 'browser-pool') });
      if (isInterrupted()) {
        await pool.close();
        pool = null;
      }
    }
    if (!isInterrupted()) {
      status = await executeRun(nodeArgs, fileArgs, options, {
        logPath,
        failureDir,
        scratchDir,
        batchAnchors,
        activePids,
        isInterrupted,
        poolEnv: { ...pool?.env, ...places?.env },
        places,
      });
    }
    if (interrupted !== null) {
      status = interrupted;
      process.exitCode = interrupted;
    }
  } finally {
    for (const signal of signals) process.off(signal, onSignal);
    stopWatching?.();
    await places?.close();
    // Its browsers keep their profiles in scratchDir.
    await pool?.close();
    await removeTempDir(failureDir);
    // Leftover processes are already killed when tracked; if a clean batch still
    // left a handle in scratchDir, sweep before retrying removal.
    await removeTempDir(scratchDir, {
      onBusy: () => killOwned(batchAnchors, { scratchDir }),
    });
    // A throw keeps the log too: the run did not pass.
    if (status === 0 && interrupted === null) await removeTempDir(outputDir);
  }
}

// The runner's argv and how the files split into batches that fit the argument budget.
export function planBatches(nodeArgs, fileArgs, { argBudget = ARG_BUDGET, testTimeoutMs, durations = null }, logPath) {
  // The explicit entry also accepts Node options alongside its file paths.
  const concurrencyArg = testConcurrencyArg([...nodeArgs, ...fileArgs]);
  const timeoutArg = testTimeoutArg([...nodeArgs, ...fileArgs], process.env, testTimeoutMs);
  const runArgs = [
    ...nodeArgs,
    ...(concurrencyArg ? [concurrencyArg] : []),
    ...(timeoutArg ? [timeoutArg] : []),
    // Node's test runner passes --import on to every test file process.
    `--import=${SPAWN_LEDGER}`,
    `--test-reporter=${SUMMARY_REPORTER}`,
    '--test-reporter-destination=stdout',
    '--test-reporter=spec',
  ];
  const fixedCost =
    argCost(process.execPath) +
    runArgs.reduce((total, arg) => total + argCost(arg), 0) +
    argCost(`--test-reporter-destination=${logPath}`) +
    argCost('.999') + // the per-batch log suffix
    argCost('--test-concurrency=999'); // the per-batch share when batches overlap
  const budget = Math.max(argBudget - fixedCost, 1);
  // An unweighted --test-shard is partitioned by Node per batch; splitting into duration queues would shard each queue
  // independently and change shard membership between cold and warm caches.
  const sharded = [...nodeArgs, ...fileArgs].some(shardFlag);
  const slots = concurrencyOf(runArgs, fileArgs);
  const order = !sharded && durations ? durationOrder(fileArgs, durations, slots) : null;
  if (order?.every((file) => argCost(file) <= budget)) {
    return {
      runArgs,
      batches: order.map((file) => [file]),
      slots,
      overlapped: true,
      batchRunArgs: () => oneAtATime(runArgs),
    };
  }
  const batches = balanceFileBatches(fileArgs, budget);
  // Batches run side by side (a sequential second batch idled the machine
  // behind the first one's slowest file), so the run's concurrency is split
  // across them instead of multiplied.
  const overlapped = batches.length > 1;
  const totalConcurrency = overlapped ? concurrencyOf(runArgs, fileArgs) : 0;
  const batchRunArgs = () => {
    if (!overlapped) return runArgs;
    const share = Math.max(1, Math.ceil(totalConcurrency / batches.length));
    return [...withoutConcurrency(runArgs), `--test-concurrency=${share}`];
  };
  return { runArgs, batches, overlapped, batchRunArgs };
}

// A file whose assertions bound elapsed time or frame order declares itself with this line: it runs with no
// other test file beside it, so its result does not depend on how loaded the machine is.
const EXCLUSIVE_DIRECTIVE = /^\/\/ @test-exclusive\b/m;

// The named files that declare EXCLUSIVE_DIRECTIVE. An argv carrying an option stays one run (see
// balanceFileBatches), and an empty one is Node's own discovery.
export async function exclusiveTestFiles(fileArgs) {
  if (fileArgs.some((arg) => String(arg).startsWith('-'))) return [];
  const declared = await Promise.all(
    fileArgs.map(async (file) => EXCLUSIVE_DIRECTIVE.test(await readFile(file, 'utf8').catch(() => '')))
  );
  return fileArgs.filter((_, index) => declared[index]);
}

const oneAtATime = (args) => [...withoutConcurrency(args), '--test-concurrency=1'];

// A place of its own for each of the hundreds of fast files of a lane would start as many `node --test`; a group this
// size gives its place back within a minute.
const FAST_GROUP_FILES = 16;

// How the files of a run on a shared PC split into batches of one place each: the fast files in groups, then every
// heavy one alone. Files only Node can tell apart (its own discovery, its shards) take one place together, or as few
// as their command lines fit in.
export function planPlaces(nodeArgs, files, { argBudget, testTimeoutMs, durations, limits, whole }, logPath) {
  const plan = (batches, kind) => {
    const { runArgs } = planBatches(nodeArgs, files, { testTimeoutMs }, logPath);
    const slots = Math.min(limits[kind].most, concurrencyOf(runArgs, files), Math.max(1, batches.length));
    return { batches, kind, slots, overlapped: batches.length > 1, batchRunArgs: () => oneAtATime(runArgs) };
  };
  if (whole) {
    const { batches } = planBatches(nodeArgs, withoutConcurrency(files), { argBudget, testTimeoutMs }, logPath);
    return [plan(batches, files.length > 0 ? placeKind(files) : 'heavy')];
  }
  const heavy = files.filter((file) => placeKind([file]) === 'heavy');
  const fast = files.filter((file) => !heavy.includes(file));
  const { slots } = plan(fast, 'fast');
  const size = Math.min(FAST_GROUP_FILES, Math.ceil(fast.length / (slots * 4)));
  const groups = [];
  for (let start = 0; start < fast.length; start += size) groups.push(fast.slice(start, start + size));
  // The order counts from two places on, however many there will be.
  const ordered = (durations && durationOrder(heavy, durations, 2)) || heavy;
  return [
    { ...plan(groups, 'fast'), addTotals: groups.length > 1 },
    plan(
      ordered.map((file) => [file]),
      'heavy'
    ),
  ].filter(({ batches }) => batches.length > 0);
}

// Prints what each group of fast files would have ended with, once for all of them.
async function printTotals(paths, startedAt, measured, failures) {
  const totals = {};
  for (const path of paths) {
    for (const [name, count] of Object.entries(JSON.parse(await readFile(path, 'utf8').catch(() => '{}')))) {
      totals[name] = (totals[name] ?? 0) + count;
    }
  }
  const failed = new Set(failures.map((record) => record.file));
  const files = Object.entries(measured).map(([file, ms]) => ({ file, ms, failed: failed.has(file) }));
  const lines = Object.entries({ ...totals, duration_ms: Date.now() - startedAt }).map(
    ([name, count]) => `ℹ ${name} ${count}`
  );
  process.stdout.write(`${lines.join('\n')}\n${files.length > 0 ? slowestFiles(files) : ''}`);
}

// Re-runs the files that failed, up to `rerunFailed` times, merging each attempt's log into the run's.
async function rerunFailures({
  failures,
  rerunFailed,
  runArgs,
  childEnv,
  batchOptions,
  logPath,
  failureDir,
  hung,
  batchAnchors,
  exclusive,
  isInterrupted,
  spawnPlaced,
}) {
  const attempts = [];
  // Failure records name files relative to the working directory, with forward slashes.
  const exclusiveRecords = new Set(exclusive.map((file) => relative(process.cwd(), file).replaceAll('\\', '/')));
  let pending = failures;
  for (let attempt = 1; attempt <= rerunFailed && pending.length > 0; attempt += 1) {
    if (isInterrupted?.()) break;
    const files = [...new Set(pending.map((record) => record.file))];
    console.error(`Re-running ${files.length} failed file(s): attempt ${attempt}/${rerunFailed}`);
    const attemptLog = `${logPath}.rerun-${attempt}`;
    const attemptFailures = join(failureDir, `rerun-${attempt}.jsonl`);
    const attemptArgs = files.some((file) => exclusiveRecords.has(file)) ? oneAtATime(runArgs) : runArgs;
    const outcome = await spawnPlaced(
      placeKind(files),
      [...attemptArgs, `--test-reporter-destination=${attemptLog}`, ...files],
      childEnv(attemptFailures),
      batchOptions(files, attemptFailures)
    );
    if (outcome.batch?.pid) batchAnchors.push(outcome.batch);
    if (outcome.hung) hung.push(outcome.hung);
    const attemptText = await readFile(attemptLog).catch(() => '');
    if (attemptText) await appendFile(logPath, attemptText);
    await rm(attemptLog, { force: true });
    if (isInterrupted?.()) break;
    attempts.push({ files, failures: await readFailureRecords(attemptFailures) });
    pending = classifyRerunOutcomes(failures, attempts).failed;
  }
  return { attempts };
}

// Runs the batches side by side, at most `slots` at a time in batch order (every one at once without it), and merges
// their logs and failure records in batch order.
// `phase` names the logs and records of a run that has more than one set of batches; '' = the only one.
async function runBatches(
  { batches, overlapped, batchRunArgs, slots = batches.length, kind, addTotals = false },
  { childEnv, batchOptions, logPath, failureDir, scratchDir, batchAnchors, isInterrupted, spawnPlaced },
  phase = ''
) {
  if (isInterrupted?.()) return { outcomes: [], failures: [], hung: [], status: 1 };
  if (batches.length > 1 && batches.some((batch) => batch.length === 0)) {
    throw new Error('runBatches received an empty batch alongside non-empty batches');
  }
  const startedAt = Date.now();
  let status = 0;
  const failures = [];
  const hung = [];
  const batchLogOf = (index) => (batches.length === 1 && !phase ? logPath : `${logPath}.${phase}${index + 1}`);
  const batchFailuresOf = (index) => join(failureDir, `${phase}batch-${index + 1}.jsonl`);
  const totalsOf = (index) => `${batchFailuresOf(index)}.totals.json`;
  const outcomes = [];
  let next = 0;
  const worker = async () => {
    while (next < batches.length && !isInterrupted?.()) {
      const index = next++;
      const batch = batches[index];
      outcomes[index] = await spawnPlaced(
        kind,
        [...batchRunArgs(), `--test-reporter-destination=${batchLogOf(index)}`, ...batch],
        { ...childEnv(batchFailuresOf(index)), ...(addTotals ? { [TOTALS_ENV]: totalsOf(index) } : {}) },
        batchOptions(batch, batchFailuresOf(index), !overlapped)
      );
    }
  };
  await Promise.all(Array.from({ length: Math.max(1, Math.min(slots, batches.length)) }, worker));
  if (outcomes.length < batches.length) {
    // An interrupt left batches unstarted: they report nothing and fail the run.
    for (let index = 0; index < batches.length; index += 1) outcomes[index] ??= { code: 1 };
  }
  for (const outcome of outcomes) {
    if (outcome.batch?.pid) batchAnchors.push(outcome.batch);
  }
  // Peers were still running while each batch exited, so the scratch root is swept once here if any batch needed reaping.
  if (overlapped && outcomes.some((outcome) => outcome.reaped)) await killOwned([], { scratchDir });
  for (const [index, outcome] of outcomes.entries()) {
    const batchLog = batchLogOf(index);
    if (outcome.hung) hung.push(outcome.hung);
    if (batchLog !== logPath) {
      const batchText = await readFile(batchLog).catch(() => '');
      if (batchText) await appendFile(logPath, batchText);
      await rm(batchLog, { force: true });
    }
    failures.push(...(await readFailureRecords(batchFailuresOf(index))));
    if (status === 0) status = outcome.code;
  }
  if (addTotals && !isInterrupted?.()) {
    const measured = await measuredDurations(failureDir, `${phase}batch-`);
    await printTotals(batches.keys().map(totalsOf), startedAt, measured, failures);
  }
  return { outcomes, failures, hung, status };
}

function batchSpawnSettings(nodeArgs, { coverageDir, scratchDir, poolEnv, activePids, isInterrupted }) {
  // Node 24's test runner drops V8 flags from each test process's execArgv; the environment still reaches it.
  const heapOptions = nodeArgs.filter((arg) => HEAP_FLAG.test(arg));
  const nodeOptions = [process.env.NODE_OPTIONS, ...heapOptions].filter(Boolean).join(' ');
  const { MIXDOG_GATE_BUNDLE_CACHE_DIR: gateBundles, [RUN_ENV]: _gateRun, ...inherited } = process.env;
  const childEnv = (recordsPath) => ({
    ...inherited,
    ...testIsolationEnv(scratchDir),
    MIXDOG_TEST_OOXML_CACHE_DIR: process.env.MIXDOG_TEST_OOXML_CACHE_DIR || join(scratchDir, 'ooxml-cache'),
    // The local gate owns its shards' cache until the last shard exits. Nested runners get their own.
    MIXDOG_TEST_BUNDLE_CACHE_DIR: gateBundles || join(scratchDir, 'bundle-cache'),
    ...poolEnv,
    [FAILURE_RECORDS_ENV]: recordsPath,
    [DURATIONS_ENV]: durationsPath(recordsPath),
    ...(coverageDir ? { NODE_V8_COVERAGE: coverageDir } : {}),
    ...(nodeOptions ? { NODE_OPTIONS: nodeOptions } : {}),
  });
  const batchOptions = (files, recordsPath, sweepScratch = true) => ({
    files,
    ledger: spawnLedgerPath(recordsPath),
    scratchDir: sweepScratch ? scratchDir : '',
    timeoutMs: positiveInt(process.env.MIXDOG_TEST_BATCH_TIMEOUT_MS) ?? DEFAULT_BATCH_TIMEOUT_MS,
    activePids,
    isInterrupted,
  });
  return { childEnv, batchOptions };
}

async function executeRun(
  givenNodeArgs,
  givenFileArgs,
  {
    argBudget = ARG_BUDGET,
    coverage = false,
    rerunFailed = 0,
    testTimeoutMs = DEFAULT_TEST_TIMEOUT_MS,
    orderByDuration = false,
    durationHints,
    suite,
  },
  { logPath, failureDir, scratchDir, batchAnchors, activePids, isInterrupted, poolEnv, places }
) {
  const sharded = [...givenNodeArgs, ...givenFileArgs].some(shardFlag);
  const named = places && !sharded ? namedFiles(givenFileArgs) : null;
  const nodeArgs = named ? [...givenNodeArgs, ...named.optionArgs] : givenNodeArgs;
  const fileArgs = named ? named.files : givenFileArgs;
  const exclusive = await exclusiveTestFiles(fileArgs);
  if (isInterrupted()) return 1;
  const shared = fileArgs.filter((file) => !exclusive.includes(file));
  const durations = orderByDuration ? { ...durationHints, ...(await readDurations()) } : null;
  if (isInterrupted()) return 1;
  const plan = planBatches(nodeArgs, shared, { argBudget, testTimeoutMs, durations }, logPath);
  const plans = places
    ? planPlaces(
        nodeArgs,
        shared,
        { argBudget, testTimeoutMs, durations, limits: places.limits, whole: !named },
        logPath
      )
    : [plan];
  const runArgs = places ? oneAtATime(plan.runArgs) : plan.runArgs;
  const coverageDir = coverage ? await mkdtemp(join(tmpdir(), 'mixdog-v8-coverage-')) : '';
  if (isInterrupted()) {
    if (coverageDir) await rm(coverageDir, { recursive: true, force: true });
    return 1;
  }
  const { childEnv, batchOptions } = batchSpawnSettings(nodeArgs, {
    coverageDir,
    scratchDir,
    poolEnv,
    activePids,
    isInterrupted,
  });
  const spawnPlaced = async (kind, args, env, batch) => {
    const giveBack = await places?.take(kind);
    try {
      return await spawnBatch(args, env, batch);
    } finally {
      await giveBack?.();
    }
  };
  const context = { childEnv, batchOptions, logPath, failureDir, scratchDir, batchAnchors, isInterrupted, spawnPlaced };
  const phases = [];
  if (!isInterrupted() && (shared.length > 0 || exclusive.length === 0)) {
    for (const [index, part] of plans.entries()) {
      const name = plans.length > 1 ? `shared-${index + 1}-` : exclusive.length ? 'shared-' : '';
      phases.push(await runBatches(part, context, name));
    }
  }
  // The exclusive files run one at a time once every other file has ended.
  if (exclusive.length > 0 && !isInterrupted()) {
    const alone = planBatches(nodeArgs, exclusive, { argBudget, testTimeoutMs }, logPath);
    const batches = places ? exclusive.map((file) => [file]) : alone.batches;
    for (const [index, batch] of batches.entries()) {
      if (isInterrupted()) break;
      const run = {
        batches: [batch],
        overlapped: false,
        batchRunArgs: () => oneAtATime(alone.runArgs),
        kind: placeKind(batch),
      };
      phases.push(await runBatches(run, context, `exclusive-${index + 1}-`));
    }
  }
  const outcomes = phases.flatMap((phase) => phase.outcomes);
  const failures = phases.flatMap((phase) => phase.failures);
  const hung = phases.flatMap((phase) => phase.hung);
  let status = phases.find((phase) => phase.status !== 0)?.status ?? 0;
  // Node passes a file whose every test the pattern leaves out.
  const byName = [...nodeArgs, ...fileArgs].some((arg) => NAME_PATTERN_FLAG.test(arg));
  if (byName && status === 0 && !isInterrupted() && Object.keys(await measuredDurations(failureDir)).length === 0) {
    console.error('--test-name-pattern matches no test of the selected files');
    status = 1;
  }

  const { attempts } = isInterrupted()
    ? { attempts: [] }
    : await rerunFailures({
        failures,
        rerunFailed,
        runArgs,
        childEnv,
        batchOptions,
        logPath,
        failureDir,
        hung,
        batchAnchors,
        exclusive,
        isInterrupted,
        spawnPlaced,
      });
  const { failed, flaky } = classifyRerunOutcomes(failures, attempts);
  process.exitCode = status;
  if (!isInterrupted()) {
    try {
      const measured = await measuredDurations(failureDir);
      const partial = [...nodeArgs, ...fileArgs].some((arg) => PARTIAL_FILE_FLAG.test(arg));
      if (orderByDuration && !partial) await storeDurations(measured);
      if (!coverage && !partial) await reportSlowdown(measured, { failureDir, failures, suite });
    } catch (error) {
      console.error(`Test durations not recorded: ${error.message}`);
    }
  }

  if (coverageDir) {
    if (!isInterrupted()) {
      const { reportCoverage } = await import('./coverage.mjs');
      await reportCoverage(coverageDir);
    }
    await rm(coverageDir, { recursive: true, force: true });
  }
  const pids = outcomes.filter((outcome) => outcome.code !== 0 && outcome.pid).map((outcome) => outcome.pid);
  process.stdout.write(`\n${formatFailureSummary({ failed, flaky, rerunFailed, hung, exitCode: status, pids })}`);
  return status;
}
