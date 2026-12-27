import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { PassThrough } from 'node:stream';
import test from 'node:test';
import { createWorkerPool } from './worker-pool.ts';
import { createWorkerRequests } from './worker-requests.ts';
import { createHostForegroundLock, FOREGROUND_LOCK_LINE_PREFIX } from './foreground-lock-host.ts';
import { RESPONSE_MARKER } from '../shared/common.ts';
import { dispatchBridgeCommand } from '../host/bridge-command-dispatch.ts';
import { underEndpoint } from '../host/command-fence.ts';

// macOS and Linux spawn the native backend: the pool names its binary before
// handing the spawn to these tests' fakes, which never run it.
process.env.MIXDOG_COMPUTER_BIN ||= 'mixdog-computer';

const windowsOnly = { skip: process.platform !== 'win32' && 'Windows only' };

function fakeChild(pid) {
  return Object.assign(new EventEmitter(), {
    pid,
    killed: false,
    exitCode: null,
    signalCode: null,
    stdin: new PassThrough(),
    stdout: new PassThrough(),
    stderr: new PassThrough(),
    kill() {
      this.killed = true;
      return true;
    },
  });
}

/** A pool over fake workers; `launcher` answers each elevated launch spawn. */
async function fakePool(t, options = {}) {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-worker-pool-'));
  const workers = [];
  const spawns = [];
  const retired = [];
  const pool = createWorkerPool({
    dataDirectory: () => directory,
    isBridgeEnabled: () => false,
    isDisposed: () => false,
    maxWorkers: options.maxWorkers,
    foregroundLock: options.foregroundLock,
    onSessionRetired: (...args) => retired.push(args),
    spawnProcess: (command, args, spawnOptions) => {
      spawns.push({ command, args, options: spawnOptions });
      if (args.includes('--elevated-launch')) {
        const launcher = fakeChild(900 + spawns.length);
        options.launcher(launcher);
        return launcher;
      }
      const child = fakeChild(options.unstarted ? undefined : 100 + workers.length);
      workers.push(child);
      return child;
    },
  });
  // The pool's own polling timers are unref'd; keep the loop alive for them.
  const keepAlive = setInterval(() => {}, 1_000);
  t.after(async () => {
    clearInterval(keepAlive);
    for (const child of workers) {
      child.exitCode = 0;
      child.emit('exit', 0);
    }
    // Native workers publish no PowerShell host script.
    await rm(directory, { recursive: true, force: true });
  });
  return { pool, directory, workers, spawns, retired };
}

const sentRequest = (child) => JSON.parse(child.stdin.read().toString());
const reply = (child, body) => child.stdout.write(`${RESPONSE_MARKER}${JSON.stringify(body)}\n`);

test('a request over the dispatch budget is refused before it reaches a worker', async (t) => {
  const { pool, workers } = await fakePool(t);
  await assert.rejects(pool.callPowerShell({ action: 'type', text: 'x'.repeat(16 * 1024 * 1024), session_id: 'a' }), {
    message: 'computer_capacity_exhausted: worker request budget exceeded; input was not dispatched',
  });
  assert.equal(workers.length, 0);
  const inFlight = [];
  for (let index = 0; index < 32; index++) {
    inFlight.push(pool.callPowerShell({ action: 'snapshot', session_id: 'a' }).catch((error) => error));
  }
  await assert.rejects(pool.callPowerShell({ action: 'snapshot', session_id: 'a' }), {
    message: 'computer_capacity_exhausted: worker request budget exceeded; input was not dispatched',
  });
  assert.equal(workers.length, 1);
  pool.retirePowerShell(workers[0], new Error('fixture cleanup'));
  for (const error of await Promise.all(inFlight)) assert.equal(error.message, 'fixture cleanup');
});

test('a worker request carries the secrets of the command it is made for, and no other request does', async (t) => {
  const { pool, workers } = await fakePool(t);
  const secrets = [['Tr0ub4dor&3', '[redacted]']];
  const host = {
    executeSerialized: async (command) => {
      assert.equal('secrets' in command, false);
      return (await pool.callPowerShell({ action: 'snapshot', session_id: 'a' })).result;
    },
  };
  const endpoint = { signal: new AbortController().signal, commit() {}, track() {} };
  const answered = dispatchBridgeCommand(host, { action: 'capture', session_id: 'a', secrets }, endpoint);
  const sent = sentRequest(workers[0]);
  assert.deepEqual(sent.secrets, secrets);
  reply(workers[0], { id: sent.id, ok: true, result: { text: 'done' } });
  assert.deepEqual(await answered, { text: 'done' });

  const plain = pool.callPowerShell({ action: 'snapshot', session_id: 'a' });
  const next = sentRequest(workers[0]);
  assert.equal('secrets' in next, false);
  reply(workers[0], { id: next.id, ok: true, result: { text: 'done' } });
  await plain;
});

const lockLine = (child, body) =>
  child.stdout.write(`${FOREGROUND_LOCK_LINE_PREFIX}${typeof body === 'string' ? body : JSON.stringify(body)}\n`);

/** A lease thread that grants every acquire and records what reached it. */
function grantingLeaseThread() {
  const posted = [];
  const start = (events) => ({
    post(message) {
      posted.push(message);
      if (message.type !== 'acquire') return;
      events.message({
        type: 'answer',
        instance: message.instance,
        action: message.action,
        seq: message.seq,
        lease: 3,
        answer: 'locked',
        deadlineAt: 1234.5,
        holding: true,
        facts: { lease: 3, answer: 'locked', worker_pid: message.pid, foreground_pid: 4242 },
      });
    },
    stop() {},
  });
  return { start, posted };
}

test('a null, malformed or foreign lease line is ignored and the worker is kept', async (t) => {
  const thread = grantingLeaseThread();
  const foregroundLock = createHostForegroundLock({
    startThread: thread.start,
    fallbackUnlock: () => ({ outcome: 'released' }),
  });
  t.after(() => foregroundLock.dispose());
  const { pool, retired } = await fakePool(t, { foregroundLock });
  const pending = pool.callPowerShell({ action: 'invoke', ref: 's1:e1', delivery: 'background', session_id: 'a' });
  const child = pool.powerShellBySession.get('a');
  const sent = sentRequest(child);
  const request = { op: 'acquire', action: sent.id, seq: 1, hold_ms: 100, answer_by: 1 };
  for (const body of [
    'null',
    '[]',
    '"acquire"',
    '{"op":',
    { op: 'acquire' },
    { ...request, hold_ms: 5_000 },
    { ...request, answer_by: null },
    { ...request, op: 'grab' },
    // An action this worker has not got in flight.
    { ...request, action: sent.id + 1 },
  ]) {
    lockLine(child, body);
  }
  assert.deepEqual(thread.posted, []);
  assert.equal(child.stdin.read(), null);
  assert.equal(pool.powerShellBySession.get('a'), child);
  reply(child, { id: sent.id, ok: true, result: { delivery_accepted: true } });
  assert.equal((await pending).ok, true);
  assert.deepEqual(retired, []);
});

test('a background reply reporting unconfirmed cleanup latches until the user clears it', async (t) => {
  const { pool, workers } = await fakePool(t);
  for (const delivery of ['foreground', 'background']) {
    const pending = pool.callPowerShell({ action: 'click', session_id: delivery, delivery });
    const child = pool.powerShellBySession.get(delivery);
    const body = { id: sentRequest(child).id, ok: false, error: 'input_cleanup_unconfirmed: release failed' };
    // A reply on another worker never settles this request.
    if (workers.length > 1) reply(workers[0], body);
    reply(child, body);
    assert.deepEqual(await pending, body);
  }
  assert.equal(pool.hasUnconfirmedBackgroundInput('foreground'), false);
  assert.equal(pool.hasUnconfirmedBackgroundInput('background'), true);
  assert.equal(pool.hasUnconfirmedBackgroundInput(), true);
  pool.clearUnconfirmedBackgroundInput();
  assert.equal(pool.hasUnconfirmedBackgroundInput(), false);
});

function exitLauncher(code, messages = []) {
  return (launcher) =>
    setImmediate(() => {
      for (const message of messages) launcher.stdout.write(`${JSON.stringify(message)}\n`);
      if (code === 1223)
        launcher.stdout.write(
          `${JSON.stringify({
            kind: 'result',
            stopped: true,
            error: 'privileged_worker_cancelled: UAC consent was declined',
          })}\n`
        );
      setImmediate(() => {
        launcher.exitCode = code === 1223 ? 1 : code;
        launcher.emit('exit', launcher.exitCode);
        launcher.stdout.end();
        launcher.stderr.end();
        launcher.emit('close', launcher.exitCode);
      });
    });
}

test('an unconfirmed elevated stop blocks input until its launcher is proven gone', windowsOnly, async (t) => {
  const { pool } = await fakePool(t, { launcher: exitLauncher(0) });
  await assert.rejects(pool.callPowerShellElevated({ action: 'click', session_id: 'a' }), {
    message: 'privileged_worker_unavailable: elevated worker returned no response',
  });
  assert.deepEqual(pool.elevatedSessionIds(), ['a']);
  assert.throws(() => pool.ensurePowerShell('b'), /^Error: privileged_worker_cleanup_unconfirmed:/);
  // No launcher identity was reported, so nothing can prove the worker gone.
  assert.equal(await pool.releaseUnconfirmedElevated(), false);
  assert.deepEqual(pool.elevatedSessionIds(), ['a']);
  assert.deepEqual(pool.pendingInactiveLedgers(), []);
});

/** A scope's endpoint as the command route supplies it: revocable, its counted requests open until they settle. */
function fakeEndpoint() {
  const controller = new AbortController();
  let revoked = false;
  const open = new Set();
  return {
    endpoint: {
      signal: controller.signal,
      commit() {
        if (revoked) throw new Error('computer use is unavailable');
      },
      track(reply) {
        open.add(reply);
        reply.then(() => open.delete(reply));
      },
    },
    revoke() {
      revoked = true;
      controller.abort();
    },
    unfinished: () => open.size,
  };
}

const turn = () => new Promise((resolve) => setImmediate(resolve));

test('a command awaiting its worker when its scope is revoked: its next request is refused before any worker sees it', async (t) => {
  const { pool, workers } = await fakePool(t);
  const scope = fakeEndpoint();
  let second;
  const command = underEndpoint(scope.endpoint, async () => {
    await pool.callPowerShell({ action: 'snapshot', session_id: 'a' });
    second = pool.callPowerShell({ action: 'click', x: 1, y: 1, session_id: 'a' });
    return second;
  });
  const child = workers[0];
  const first = sentRequest(child);
  assert.equal(scope.unfinished(), 1, 'the admitted request is counted');
  scope.revoke();
  reply(child, { id: first.id, ok: true, result: {} });
  await assert.rejects(command, /computer use is unavailable/);
  assert.equal(child.stdin.read(), null, 'the continuation reached no worker');
  await turn();
  assert.equal(scope.unfinished(), 0);
  // A release of what the worker holds is teardown: it still goes, counted.
  const release = underEndpoint(scope.endpoint, () =>
    pool.callPowerShell({ action: 'release_held_input', session_id: 'a' })
  );
  const sent = sentRequest(child);
  assert.equal(sent.action, 'release_held_input');
  assert.equal(scope.unfinished(), 1);
  reply(child, { id: sent.id, ok: true, result: {} });
  await release;
});

test('a request its worker retirement ended stays counted until that worker exit is observed, and the retiring worker gets nothing more', async (t) => {
  const { pool, workers } = await fakePool(t);
  const scope = fakeEndpoint();
  const running = underEndpoint(scope.endpoint, () => pool.callPowerShell({ action: 'snapshot', session_id: 'a' }));
  const child = workers[0];
  sentRequest(child);
  pool.retirePowerShell(child, new Error('computer bridge stopped'));
  await assert.rejects(running, /computer bridge stopped/);
  assert.equal(child.killed, true);
  await turn();
  assert.equal(scope.unfinished(), 1, 'not settled by the kill: the worker may still be acting');
  // A new request of the session goes to a new worker, never to the retiring one.
  const next = pool.callPowerShell({ action: 'snapshot', session_id: 'a' }).catch(() => {});
  assert.equal(workers.length, 2);
  assert.equal(child.stdin.read(), null);
  pool.retirePowerShell(workers[1], new Error('fixture cleanup'));
  await next;
  child.exitCode = 1;
  child.emit('exit', 1);
  await turn();
  assert.equal(scope.unfinished(), 0, 'settled once its exit is observed');
});

test('a retiring worker is sent no request, even by a caller that still holds it', async () => {
  const requests = createWorkerRequests();
  const child = fakeChild(7);
  requests.retire(child, new Error('computer bridge stopped'));
  const traits = {
    sessionId: 'a',
    pointerFeedback: false,
    mode: 'background',
    input: true,
    backgroundPressRelease: false,
  };
  await assert.rejects(requests.dispatch(child, 1, '{"id":1}\n', traits, 1_000), /^Error: computer_worker_retiring:/);
  assert.equal(child.stdin.read(), null);
});

test('a request answered while its worker is retired (an unconfirmed capture cleanup) stays counted until the worker exit is observed', async (t) => {
  const { pool, workers } = await fakePool(t);
  const scope = fakeEndpoint();
  const capturing = underEndpoint(scope.endpoint, () =>
    pool.callPowerShell({ action: 'window_capture', session_id: 'a', read_only: true })
  );
  const child = workers[0];
  const sent = sentRequest(child);
  reply(child, { id: sent.id, ok: true, result: { capture_cleanup: { status: 'unconfirmed' } } });
  await capturing;
  assert.equal(child.killed, true, 'the worker was retired, and the request still answered');
  await turn();
  assert.equal(scope.unfinished(), 1, 'answered, but its retired worker may still act');
  child.exitCode = 1;
  child.emit('exit', 1);
  await turn();
  assert.equal(scope.unfinished(), 0);
});
