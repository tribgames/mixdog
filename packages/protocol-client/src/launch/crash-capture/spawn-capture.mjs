import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { writeJsonAtomicSync } from '../../../../../src/runtime/shared/atomic-file.mjs';
import { daemonCrashCaptureDir } from './paths.mjs';
import { pruneDaemonCrashCaptures } from './retention.mjs';
import { describeExit } from './daemon-exit-record.mjs';

// Bounded search for an unused boot identity; the raw capture is created
// exclusively, so an existing artifact can never be adopted or overwritten.
const CAPTURE_ID_ATTEMPTS = 8;
// One mirrored drain per lifecycle event; a crashing daemon must never push
// megabytes of native text through the launcher's own log.
const MIRROR_MAX_BYTES = 16 * 1024;
const MESSAGE_MAX_CHARS = 512;
const HEAP_FLAG_RE = /^--max-(?:old-space|semi-space|heap)-size=/;
// Bytes of fd 2 a failure summary scans (the newest ones when larger).
const SUMMARY_SCAN_MAX_BYTES = 256 * 1024;
// Node's uncaught-error report (`TypeError: …`, `Error [ERR_…]: …`), V8's
// fatal abort and the daemon's own `fatal boot error` log line.
const STDERR_ERROR_LINE_RE = /\b[A-Z][A-Za-z]*Error\b(?: \[[A-Z0-9_]+\])?:|^Error\b|FATAL ERROR|(?<!non-)\bfatal\b/;
const trackedCaptures = new WeakMap();

function stamp(ms) {
  const iso = new Date(ms).toISOString();
  return `${iso.slice(0, 10).replaceAll('-', '')}-${iso.slice(11, 19).replaceAll(':', '')}`;
}

function boundedMessage(value) {
  const text = String(value ?? '')
    .replace(/\s+/g, ' ')
    .trim();
  return text.length <= MESSAGE_MAX_CHARS ? text : `${text.slice(0, MESSAGE_MAX_CHARS)}…`;
}

function heapFlags(execArgv) {
  return (Array.isArray(execArgv) ? execArgv : []).map((arg) => String(arg)).filter((arg) => HEAP_FLAG_RE.test(arg));
}

// EXCLUSIVE create: a colliding identity must never adopt, reuse or overwrite
// somebody else's evidence.
function allocateCaptureFiles(captureDir, { startedAtMs, launcherPid, nonce }) {
  for (let attempt = 1; ; attempt += 1) {
    const stem = `daemon-${stamp(startedAtMs)}-${launcherPid}-${nonce()}`;
    const capturePath = path.join(captureDir, `${stem}.err.log`);
    const recordPath = path.join(captureDir, `${stem}.json`);
    let fd = null;
    try {
      fd = fs.openSync(capturePath, 'ax');
      if (fs.existsSync(recordPath)) {
        // A sidecar without its raw file still owns this identity.
        fs.closeSync(fd);
        fd = null;
        fs.rmSync(capturePath, { force: true });
        throw Object.assign(new Error('capture identity in use'), { code: 'EEXIST' });
      }
    } catch (error) {
      if (fd !== null) {
        try {
          fs.closeSync(fd);
        } catch {}
      }
      if (error?.code === 'EEXIST' && attempt < CAPTURE_ID_ATTEMPTS) continue;
      throw error;
    }
    return { fd, stem, capturePath, recordPath };
  }
}

function openCapture(capture, { captureDir, prune, launcherPid, nonce }) {
  try {
    fs.mkdirSync(captureDir, { recursive: true });
    if (prune) pruneDaemonCrashCaptures({ dir: captureDir });
    const files = allocateCaptureFiles(captureDir, { startedAtMs: capture.startedAtMs, launcherPid, nonce });
    capture.writeFd = files.fd;
    capture.stem = files.stem;
    capture.capturePath = files.capturePath;
    capture.recordPath = files.recordPath;
    capture.record.stderrFile = `${files.stem}.err.log`;
    // Claim ownership before the fork: a concurrent launcher pruning this
    // directory must see a launch in progress, not an orphan raw file.
    persist(capture);
  } catch (error) {
    closeWriteFd(capture);
    capture.capturePath = null;
    capture.recordPath = null;
    capture.record.stderrFile = null;
    capture.log(`daemon crash capture unavailable: ${boundedMessage(error?.message || error)}`);
  }
}

function closeWriteFd(capture) {
  if (capture.writeFd === null) return;
  try {
    fs.closeSync(capture.writeFd);
  } catch {}
  capture.writeFd = null;
}

function persist(capture) {
  if (!capture.recordPath || capture.removed) return;
  try {
    // Atomic: a pruner reading this sidecar concurrently must never see a
    // half-written document and conclude the boot is dead.
    writeJsonAtomicSync(capture.recordPath, capture.record, { mode: 0o600 });
  } catch {
    /* diagnostics are best effort */
  }
}

function captureSize(capture) {
  if (!capture.capturePath) return 0;
  try {
    return fs.statSync(capture.capturePath).size;
  } catch {
    return 0;
  }
}

function removeCapture(capture) {
  capture.removed = true;
  for (const file of [capture.capturePath, capture.recordPath]) {
    if (!file) continue;
    try {
      fs.rmSync(file, { force: true });
    } catch {}
  }
}

function mirrorText(log, text) {
  for (const line of String(text || '').split('\n')) {
    const row = line.trimEnd();
    if (row) log(row);
  }
}

/** Mirror only the bytes not mirrored yet, so one line never reaches the
 *  launcher's log twice across ready/exit/timeout drains. */
function mirror(capture) {
  if (!capture.capturePath || capture.removed) return;
  const size = captureSize(capture);
  if (size <= capture.readOffset) return;
  let skipped = 0;
  if (size - capture.readOffset > MIRROR_MAX_BYTES) {
    skipped = size - capture.readOffset - MIRROR_MAX_BYTES;
    capture.readOffset = size - MIRROR_MAX_BYTES;
  }
  let text = '';
  try {
    const handle = fs.openSync(capture.capturePath, 'r');
    try {
      const buffer = Buffer.allocUnsafe(size - capture.readOffset);
      const bytesRead = fs.readSync(handle, buffer, 0, buffer.length, capture.readOffset);
      capture.readOffset += bytesRead;
      text = buffer.subarray(0, bytesRead).toString('utf8');
    } finally {
      fs.closeSync(handle);
    }
  } catch {
    return;
  }
  if (skipped > 0) {
    capture.log(`daemon stderr: skipped ${skipped} earlier byte(s), full text in ${capture.capturePath}`);
  }
  mirrorText(capture.log, text);
}

function noteReady(capture) {
  const { record } = capture;
  if (record.ready) return;
  record.ready = true;
  record.readyAt = new Date(capture.now()).toISOString();
  mirror(capture);
  persist(capture);
}

function noteForcedTermination(
  capture,
  { by = 'desktop', reason = 'forced termination', killerPid = process.pid } = {}
) {
  const { record } = capture;
  if (record.exitedAt) return false;
  if (capture.recordPath) {
    try {
      const written = JSON.parse(fs.readFileSync(capture.recordPath, 'utf8'));
      if (written?.daemonExit) record.daemonExit = written.daemonExit;
      if (written?.exitReason) record.exitReason = written.exitReason;
      if (written?.exitedAt) return false;
    } catch {
      /* no sidecar, or unreadable: the launcher's own view stands */
    }
  }
  const forcedBy = boundedMessage(by || 'desktop');
  const forcedReason = boundedMessage(reason || 'forced termination');
  record.forcedTermination = {
    by: forcedBy,
    pid: Number.isInteger(killerPid) ? killerPid : null,
    reason: forcedReason,
    at: new Date(capture.now()).toISOString(),
  };
  record.exitReason = record.exitReason || boundedMessage(`killed by ${forcedBy}: ${forcedReason}`);
  record.stderrBytes = Math.max(Number(record.stderrBytes) || 0, captureSize(capture));
  persist(capture);
  return true;
}

/** Record an intentional force-kill on a child tracked in this process before terminating it. */
export function noteChildForcedTermination(child, info) {
  const capture = child && typeof child === 'object' ? trackedCaptures.get(child) : null;
  return capture ? noteForcedTermination(capture, info) : false;
}

function noteExit(capture, { code = null, signal = null } = {}) {
  const { record } = capture;
  closeWriteFd(capture);
  if (record.exitedAt) return;
  const at = capture.now();
  record.exitedAt = new Date(at).toISOString();
  record.exitCode = Number.isInteger(code) ? code : null;
  record.exitSignal = signal ? String(signal) : null;
  record.uptimeMs = Math.max(0, at - capture.startedAtMs);
  record.stderrBytes = captureSize(capture);
  // The daemon may have written its own exit block into this sidecar, or a
  // caller may have recorded a forced termination before killing it; keep both
  // (this write replaces the whole document) and never leave a bare exit.
  try {
    const written = JSON.parse(fs.readFileSync(capture.recordPath, 'utf8'));
    if (written?.daemonExit) record.daemonExit = written.daemonExit;
    if (written?.forcedTermination) record.forcedTermination = written.forcedTermination;
    if (written?.exitReason) record.exitReason = written.exitReason;
  } catch {
    /* no sidecar, or unreadable: the launcher's own view stands */
  }
  record.exitReason = record.exitReason || describeExit(record.exitCode, record.exitSignal);
  mirror(capture);
  // A contender that lost the singleton claim exits 0 with nothing to say:
  // keeping a file per losing spawn would bury the boots that do matter.
  const uninteresting =
    !record.ready &&
    record.exitCode === 0 &&
    record.exitSignal === null &&
    record.stderrBytes === 0 &&
    !record.error &&
    !record.forcedTermination;
  if (uninteresting) removeCapture(capture);
  else persist(capture);
  capture.log(
    `daemon exit pid=${record.pid ?? '?'} code=${record.exitCode ?? '-'}` +
      ` signal=${record.exitSignal ?? '-'} ready=${record.ready ? 1 : 0}` +
      ` uptimeMs=${record.uptimeMs} stderrBytes=${record.stderrBytes}` +
      (capture.removed || !capture.capturePath ? '' : ` capture=${capture.capturePath}`)
  );
}

function noteReplaced(capture, pid) {
  const { record } = capture;
  if (record.exitedAt || !record.pid || record.pid === pid) return;
  const at = capture.now();
  mirror(capture);
  const replaced = {
    ...record,
    exitedAt: new Date(at).toISOString(),
    exitCode: null,
    exitSignal: null,
    exitReason: `killed by its supervisor: main thread stopped answering; replacement pid=${pid}`,
    uptimeMs: Math.max(0, at - capture.startedAtMs),
    stderrBytes: captureSize(capture),
  };
  if (capture.recordPath) {
    const dir = path.dirname(capture.recordPath);
    for (let attempt = 1; attempt <= CAPTURE_ID_ATTEMPTS; attempt += 1) {
      const recordPath = path.join(dir, `daemon-${stamp(at)}-${record.launcherPid}-${capture.nonce()}.json`);
      try {
        fs.writeFileSync(recordPath, JSON.stringify(replaced), { mode: 0o600, flag: 'wx' });
        break;
      } catch (error) {
        if (error?.code !== 'EEXIST') break;
      }
    }
  }
  capture.log(`daemon pid=${record.pid} replaced by its supervisor with pid=${pid} (frozen)`);
  capture.startedAtMs = at;
  Object.assign(record, { pid, spawnedAt: replaced.exitedAt, ready: false, readyAt: null });
  persist(capture);
}

/** Record a spawn failure — the synchronous `fork` throw AND the
 *  asynchronous `'error'` event, which may arrive with no `'exit'` at all.
 *  Idempotent, so a launcher may call it alongside the tracked listener. */
function noteSpawnError(capture, error) {
  const { record } = capture;
  closeWriteFd(capture);
  if (record.error === null) record.error = boundedMessage(error?.message || error);
  if (!record.pid && !record.exitedAt) {
    // No child ever existed: this boot is terminal, so the sidecar must not
    // look like a launch still in progress.
    record.exitedAt = new Date(capture.now()).toISOString();
    record.stderrBytes = captureSize(capture);
    if (record.stderrBytes === 0 && capture.capturePath) {
      // Nothing was ever written to fd 2: keep the record, drop the empty file.
      try {
        fs.rmSync(capture.capturePath, { force: true });
      } catch {}
      record.stderrFile = null;
      capture.capturePath = null;
    }
  }
  // A child that did spawn keeps its lifecycle open: `noteExit` still fills
  // in the code/signal if the runtime reports one.
  persist(capture);
}

// Pipe delivery is independent of the IPC 'ready' message and of the
// child's exit: bytes written before ready can still be in flight after
// it, and a native fd 2 error arrives long after. Drain until the STREAM
// itself ends — cutting at ready or at exit silently drops those lines.
// (The daemon's own redirect moves its JS logging to the file at ready,
// so this cannot duplicate daemon log lines.) The launcher still unrefs
// this stream, so nothing here extends its lifetime.
function drainStderrPipe(capture, stream) {
  const onData = (chunk) => {
    // No capture file to read back: keep the newest bytes for summary().
    capture.pipeText = `${capture.pipeText}${chunk}`.slice(-SUMMARY_SCAN_MAX_BYTES);
    mirrorText(capture.log, chunk);
  };
  stream.on('data', onData);
  return new Promise((resolve) => {
    const finish = () => {
      try {
        stream.off('data', onData);
      } catch {}
      resolve();
    };
    stream.once('end', finish);
    stream.once('close', finish);
    stream.once('error', finish);
  });
}

/** The candidate's fd 2 as text: the capture file (its newest bytes when
 *  large) or, when fd 2 fell back to a pipe, what that pipe delivered. */
function stderrText(capture) {
  if (!capture.capturePath || capture.removed) return capture.pipeText;
  try {
    const handle = fs.openSync(capture.capturePath, 'r');
    try {
      const size = fs.fstatSync(handle).size;
      const length = Math.min(size, SUMMARY_SCAN_MAX_BYTES);
      const buffer = Buffer.allocUnsafe(length);
      const bytesRead = fs.readSync(handle, buffer, 0, length, size - length);
      return buffer.subarray(0, bytesRead).toString('utf8');
    } finally {
      fs.closeSync(handle);
    }
  } catch {
    return capture.pipeText;
  }
}

/** What a launcher that gave up on this boot needs to name its cause: the
 *  lifecycle as far as observed, the first error line on fd 2 (else its last
 *  line, where a stalled boot stopped) and where the full text is. */
function summarize(capture) {
  const { record } = capture;
  const lines = stderrText(capture)
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  const errorLine = lines.find((line) => STDERR_ERROR_LINE_RE.test(line));
  return {
    pid: record.pid,
    ready: record.ready,
    spawnedAt: record.spawnedAt,
    exitedAt: record.exitedAt,
    exitCode: record.exitCode,
    exitSignal: record.exitSignal,
    exitReason: record.exitReason ?? null,
    uptimeMs: record.uptimeMs,
    error: record.error,
    stderrErrorLine: errorLine ? boundedMessage(errorLine) : null,
    stderrLastLine: lines.length > 0 ? boundedMessage(lines.at(-1)) : null,
    stderrPath: capture.removed ? null : capture.capturePath,
  };
}

/** Attach to the forked child: record its identity and keep a lifetime
 *  listener that survives the ready handoff, so a later exit is still
 *  correlated to this pid, boot time and ready state. */
function trackChild(capture, child, { detached = false, execArgv = [] } = {}) {
  const { record } = capture;
  record.pid = Number(child?.pid) || null;
  record.detached = Boolean(detached);
  record.heapFlags = heapFlags(execArgv);
  if (child && typeof child === 'object') trackedCaptures.set(child, capture);
  // The child holds its own duplicate; the launcher must not keep the file
  // open for its own lifetime.
  closeWriteFd(capture);
  persist(capture);
  if (capture.capturePath) capture.log(`daemon crash capture pid=${record.pid ?? '?'} file=${capture.capturePath}`);
  if (capture.stderrStdio === 'pipe' && child?.stderr) {
    capture.pipeDrained = drainStderrPipe(capture, child.stderr);
  }
  // `once` never refs the event loop by itself, so this adds no parent-side
  // lifetime dependency for the detached daemon.
  child?.once?.('exit', (code, signal) => noteExit(capture, { code, signal }));
  // An asynchronous spawn failure (bad exec path, EACCES) emits 'error' and
  // need not emit 'exit' at all — without this the sidecar would keep
  // claiming a launch in progress forever.
  child?.once?.('error', (error) => noteSpawnError(capture, error));
}

/**
 * Open one boot's capture before forking the daemon.
 *
 * `stderrStdio` is the value the launcher must put in `stdio[2]`: a file
 * descriptor when the capture opened, otherwise `'pipe'` so boot diagnostics
 * still reach the launcher's log. The launcher keeps owning its own spawn
 * promise; this handle only records and mirrors.
 */
export function beginDaemonSpawnCapture({
  launcher = 'daemon',
  log = () => {},
  dataDir = null,
  env = process.env,
  dir = null,
  launcherPid = process.pid,
  now = Date.now,
  prune = true,
  nonce = () => randomBytes(2).toString('hex'),
} = {}) {
  const captureDir = dir || daemonCrashCaptureDir({ dataDir, env });
  const startedAtMs = now();
  const capture = {
    record: {
      kind: 'mixdog-daemon-crash-capture',
      launcher: String(launcher),
      launcherPid: Number(launcherPid) || 0,
      pid: null,
      detached: null,
      heapFlags: [],
      stderrFile: null,
      spawnedAt: new Date(startedAtMs).toISOString(),
      readyAt: null,
      exitedAt: null,
      ready: false,
      exitCode: null,
      exitSignal: null,
      uptimeMs: null,
      stderrBytes: 0,
      error: null,
    },
    log,
    now,
    nonce,
    startedAtMs,
    stem: null,
    capturePath: null,
    recordPath: null,
    writeFd: null,
    readOffset: 0,
    removed: false,
    pipeDrained: null,
    pipeText: '',
    stderrStdio: 'pipe',
  };
  openCapture(capture, { captureDir, prune, launcherPid, nonce });
  // Captured BEFORE the parent closes its copy: the child keeps its own
  // duplicate of this descriptor for its whole life.
  capture.stderrStdio = capture.writeFd === null ? 'pipe' : capture.writeFd;

  return {
    stderrStdio: capture.stderrStdio,
    get stem() {
      return capture.stem;
    },
    get capturePath() {
      return capture.capturePath;
    },
    get recordPath() {
      return capture.recordPath;
    },
    track: (child, options) => trackChild(capture, child, options),
    noteReady: () => noteReady(capture),
    noteReplaced: (pid) => noteReplaced(capture, pid),
    noteForcedTermination: (info) => noteForcedTermination(capture, info),
    noteExit: (outcome) => noteExit(capture, outcome),
    noteSpawnError: (error) => noteSpawnError(capture, error),
    mirror: () => mirror(capture),
    /** Resolves when a fallback stderr pipe has ended; immediate when fd 2 is
     *  captured to a file. Lets a caller observe the last mirrored line. */
    whenDrained: () => capture.pipeDrained || Promise.resolve(),
    /** Drop the launcher's own copy of the capture descriptor without
     *  recording anything — the child, if any, keeps its duplicate. */
    release: () => closeWriteFd(capture),
    snapshot: () => ({ ...capture.record }),
    summary: () => summarize(capture),
  };
}
