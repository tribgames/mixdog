import { spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { linkSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

export const GATE_PASS_FILENAME = 'mixdog-gate-passes.json';
const SHA_RE = /^[0-9a-f]{40}$/;
const DEFAULT_MAX_ENTRIES = 50;

export function gatePassFilePath(gitCommonDir) {
  return gitCommonDir ? join(gitCommonDir, GATE_PASS_FILENAME) : null;
}

export function resolveGitCommonDir(cwd) {
  const result = spawnSync('git', ['rev-parse', '--path-format=absolute', '--git-common-dir'], {
    cwd,
    encoding: 'utf8',
    windowsHide: true,
  });
  return result.status === 0 ? result.stdout.trim() || null : null;
}

function validPasses(passes) {
  const valid = {};
  if (!passes || typeof passes !== 'object' || Array.isArray(passes)) return valid;
  for (const [sha, entry] of Object.entries(passes)) {
    if (!SHA_RE.test(sha) || !entry || typeof entry !== 'object' || typeof entry.passedAt !== 'string') continue;
    valid[sha] = {
      passedAt: entry.passedAt,
      ...(typeof entry.durationMs === 'number' && Number.isFinite(entry.durationMs) && entry.durationMs >= 0
        ? { durationMs: Math.round(entry.durationMs) }
        : {}),
    };
  }
  return valid;
}

function validRuns(runs) {
  const valid = {};
  if (!runs || typeof runs !== 'object' || Array.isArray(runs)) return valid;
  for (const [id, run] of Object.entries(runs)) {
    if (run && SHA_RE.test(run.sha ?? '') && Number.isSafeInteger(run.pid)) valid[id] = { sha: run.sha, pid: run.pid };
  }
  return valid;
}

// What a skip decision reads: a record that cannot be read counts as no passes, which only ever runs more.
export function readGatePasses(file) {
  try {
    return validPasses(JSON.parse(readFileSync(file, 'utf8'))?.passes);
  } catch {
    return {};
  }
}

export function findGatePass(file, sha) {
  if (!file || !SHA_RE.test(sha ?? '')) return null;
  return readGatePasses(file)[sha] ?? null;
}

function processAlive(pid) {
  if (!Number.isSafeInteger(pid) || pid <= 0) return false;
  if (pid === process.pid) return true;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error?.code !== 'ESRCH';
  }
}

const pause = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);

// The process a lock names, or 0 when its contents name none.
function lockHolder(text) {
  try {
    const pid = JSON.parse(text)?.pid;
    return Number.isSafeInteger(pid) && pid > 0 ? pid : 0;
  } catch {
    return 0;
  }
}

// Every change to the record reads, changes and writes it under `<file>.lock`, so no two runs interleave theirs. The lock
// is written whole beside its name and then linked to it, which fails if it exists: it never appears on disk without its
// holder. So a lock whose contents name no process, or one that has ended, was left behind and is taken over.
function withRecordLock(file, change) {
  const lock = `${file}.lock`;
  const staged = `${lock}.${process.pid}.${randomUUID()}.tmp`;
  try {
    writeFileSync(staged, JSON.stringify({ pid: process.pid }));
    for (;;) {
      try {
        linkSync(staged, lock);
        break;
      } catch (error) {
        if (error?.code !== 'EEXIST') throw error;
      }
      let text;
      try {
        text = readFileSync(lock, 'utf8');
      } catch (readError) {
        if (readError?.code !== 'ENOENT') throw readError;
        continue;
      }
      if (processAlive(lockHolder(text))) pause(20);
      else rmSync(lock, { force: true });
    }
  } finally {
    rmSync(staged, { force: true });
  }
  try {
    return change();
  } finally {
    rmSync(lock, { force: true });
  }
}

// The whole record as it is on disk. A missing record is empty; one whose bytes are not a record is replaced by the
// write that follows (so what it held is known to be gone); one that cannot be read at all throws.
function readRecord(file) {
  let text;
  try {
    text = readFileSync(file, 'utf8');
  } catch (error) {
    if (error?.code === 'ENOENT') return { passes: {}, runs: {} };
    throw new Error(`gate pass record ${file} cannot be read (${error.message})`);
  }
  let parsed;
  try {
    parsed = JSON.parse(text);
  } catch {
    return { passes: {}, runs: {} };
  }
  return { passes: validPasses(parsed?.passes), runs: validRuns(parsed?.runs) };
}

// Atomic temp-file + rename write (same pattern as saveTimingHistory): a reader finds the previous record or this one.
function writeRecord(file, { passes, runs }) {
  const temp = `${file}.${process.pid}.${randomUUID()}.tmp`;
  try {
    writeFileSync(temp, `${JSON.stringify({ version: 1, passes, runs }, null, 2)}\n`);
    renameSync(temp, file);
  } catch (error) {
    rmSync(temp, { force: true });
    throw error;
  }
}

function addPass(record, sha, { passedAt, durationMs, maxEntries }) {
  record.passes[sha] = {
    passedAt,
    ...(typeof durationMs === 'number' && Number.isFinite(durationMs) && durationMs >= 0
      ? { durationMs: Math.round(durationMs) }
      : {}),
  };
  record.passes = Object.fromEntries(
    Object.entries(record.passes)
      .sort(([, a], [, b]) => Date.parse(b.passedAt) - Date.parse(a.passedAt))
      .slice(0, maxEntries)
  );
}

// Records a pass directly, outside any run (a pass proven elsewhere). Returns the error, or null.
export function recordGatePass(
  file,
  sha,
  { passedAt = new Date().toISOString(), durationMs, maxEntries = DEFAULT_MAX_ENTRIES } = {}
) {
  if (!file || !SHA_RE.test(sha ?? '')) {
    return new Error(`invalid gate pass target (${file ?? 'none'}, ${sha ?? 'none'})`);
  }
  try {
    withRecordLock(file, () => {
      const record = readRecord(file);
      addPass(record, sha, { passedAt, durationMs, maxEntries });
      writeRecord(file, record);
    });
    return null;
  } catch (error) {
    return error;
  }
}

// A run of `sha` starts: its earlier pass is withdrawn and the run is registered, both written before this returns, so
// the pass stands again only if a run passes (endGateRun). Throws when that cannot be established; the run must stop.
export function beginGateRun(file, sha, { pid = process.pid } = {}) {
  if (!file || !SHA_RE.test(sha ?? '')) throw new Error(`invalid gate run target (${file ?? 'none'}, ${sha ?? 'none'})`);
  const id = randomUUID();
  withRecordLock(file, () => {
    const record = readRecord(file);
    delete record.passes[sha];
    record.runs[id] = { sha, pid };
    writeRecord(file, record);
  });
  return id;
}

// A run ends. A passed run records its pass only while no other run of the same commit is still running: any run that
// could fail after this pass started before it and must not be outlived by it, and any run that starts later withdraws
// it (beginGateRun). Runs whose process ended without ending their run are dropped (they failed before now). Returns
// whether the pass was recorded and, if not, why.
export function endGateRun(
  file,
  id,
  { passed = false, passedAt = new Date().toISOString(), durationMs, maxEntries = DEFAULT_MAX_ENTRIES } = {}
) {
  return withRecordLock(file, () => {
    const record = readRecord(file);
    const run = record.runs[id];
    delete record.runs[id];
    for (const [other, entry] of Object.entries(record.runs)) {
      if (!processAlive(entry.pid)) delete record.runs[other];
    }
    let outcome = { recorded: false, reason: 'the run failed' };
    if (passed && !run) outcome = { recorded: false, reason: 'the run is no longer registered in the record' };
    else if (passed && Object.values(record.runs).some((entry) => entry.sha === run.sha)) {
      outcome = { recorded: false, reason: 'another run of this commit is still running' };
    } else if (passed) {
      addPass(record, run.sha, { passedAt, durationMs, maxEntries });
      outcome = { recorded: true };
    }
    writeRecord(file, record);
    return outcome;
  });
}
