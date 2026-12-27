import assert from 'node:assert/strict';
import test from 'node:test';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInactiveLedgerRegistry, processIdentityGone } from '../backend/inactive-ledger-registry.ts';
import { createSessionLifecycle } from './session-lifecycle.ts';
import { createExecutionState } from './execution-state.ts';
import { ComputerUseCoordinator } from '../session/coordinator.ts';

for (const turnFailure of [false, true]) {
  test(`Stop cleans native input before the daemon replies and keeps failures paused (${turnFailure})`, async () => {
    const coordinator = new ComputerUseCoordinator();
    const execution = createExecutionState();
    execution.activeExecutionsBySession.set('fixture', { sessionId: 'fixture', aborted: false });
    let nativeStopped = false;
    const host = createSessionLifecycle({
      coordinator,
      execution,
      powerShellBySession: new Map(),
      workerLastUsedAt: new Map(),
      retirePowerShell() {},
      callPowerShell: async () => ({ ok: true }),
      cancelElevatedSession: async () => {
        nativeStopped = true;
        return true;
      },
      elevatedSessionIds: () => ['fixture'],
      sessionIdFor: (command) => command.session_id,
      releaseSessionState() {},
      invalidateWorkerGeneration() {},
      releaseCaptureSession() {},
      cleanupInput: async () => true,
      runCommand: async () => ({ text: '' }),
      recaptureRequiredReply: async () => null,
    });
    let confirm, fail;
    const turns = new Promise((resolve, reject) => {
      confirm = resolve;
      fail = reject;
    });
    coordinator.pauseForUser('user_stop', ['fixture']);
    const stopping = host.stopAllComputerSessions(true, turns);
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(nativeStopped, true, 'daemon latency must not delay native input cancellation');
    assert.equal(coordinator.snapshot().cleanupState, 'ready');
    assert.equal(coordinator.snapshot().userControlActive, true);
    if (turnFailure) {
      const rejected = assert.rejects(stopping, /computer_stop_unconfirmed/);
      fail(new Error('computer_stop_unconfirmed'));
      await rejected;
      confirm();
      await new Promise((resolve) => setImmediate(resolve));
      assert.equal(coordinator.snapshot().userControlActive, true);
      assert.throws(() => coordinator.assertAutomationAllowed());
    } else {
      confirm();
      await stopping;
      coordinator.assertAutomationAllowed();
      assert.equal(coordinator.snapshot().userControlActive, false);
    }
    coordinator.reset();
  });
}

test('abort does not report cleanup success before elevated termination is confirmed', async () => {
  for (const confirmed of [true, false]) {
    const computerUseCoordinator = new ComputerUseCoordinator();
    let confirm;
    let cancellationRequested = false;
    const stopped = new Promise((resolve) => {
      confirm = resolve;
    });
    const execution = createExecutionState();
    const active = { sessionId: 'test', aborted: false };
    execution.activeExecutionsBySession.set('test', active);
    const host = createSessionLifecycle({
      coordinator: computerUseCoordinator,
      powerShellBySession: new Map(),
      workerLastUsedAt: new Map(),
      retirePowerShell() {},
      callPowerShell: async () => ({ ok: true }),
      cancelElevatedSession: () => {
        cancellationRequested = true;
        return stopped;
      },
      elevatedSessionIds: () => ['test'],
      sessionIdFor: () => 'test',
      releaseSessionState() {},
      invalidateWorkerGeneration() {},
      releaseCaptureSession() {},
      execution,
      runCommand: async () => ({ text: '' }),
      recaptureRequiredReply: async () => null,
    });
    let finished = false;
    const abort = host.abortComputerSession({ action: 'session_abort', session_id: 'test' }).finally(() => {
      finished = true;
    });
    await Promise.resolve();
    assert.equal(cancellationRequested, true);
    assert.equal(active.aborted, true);
    assert.equal(finished, false);
    confirm(confirmed);
    if (confirmed) assert.match((await abort).text, /session aborted/);
    else {
      await assert.rejects(abort, /computer_abort_cleanup_unconfirmed/);
      assert.throws(() => computerUseCoordinator.resumeAfterUserTakeover(), /computer_cleanup_pending/);
    }
  }
});

test('Stop cannot use global key release as proof of target-local message cleanup', async () => {
  const coordinator = new ComputerUseCoordinator();
  let released = 0;
  const host = createSessionLifecycle({
    coordinator,
    execution: createExecutionState(),
    powerShellBySession: new Map(),
    workerLastUsedAt: new Map(),
    retirePowerShell() {},
    callPowerShell: async () => ({ ok: true }),
    cancelElevatedSession: async () => true,
    elevatedSessionIds: () => [],
    sessionIdFor: (command) => command.session_id,
    releaseSessionState() {},
    invalidateWorkerGeneration() {},
    releaseCaptureSession() {},
    waitForResidentWorkersExit: async () => true,
    cleanupInput: async () => {
      released++;
      return true;
    },
    hasUnconfirmedBackgroundInput: () => true,
    runCommand: async () => ({ text: '' }),
    recaptureRequiredReply: async () => null,
  });
  coordinator.beginCleanup('background')(false);
  await assert.rejects(host.stopAllComputerSessions(), /computer_background_cleanup_unconfirmed/);
  assert.equal(released, 1);
  assert.equal(coordinator.snapshot().cleanupState, 'failed');
  assert.throws(() => coordinator.assertAutomationAllowed(), /computer_cleanup_pending/);
});

test('abort keeps target acquisition and resume blocked until worker exit AND input cleanup finish', async () => {
  const coordinator = new ComputerUseCoordinator();
  const execution = createExecutionState();
  execution.activeExecutionsBySession.set('a', { sessionId: 'a', aborted: false });
  let exitWorker;
  let cleanInput;
  const stopped = new Promise((resolve) => {
    exitWorker = resolve;
  });
  const cleaned = new Promise((resolve) => {
    cleanInput = resolve;
  });
  const host = createSessionLifecycle({
    coordinator,
    execution,
    powerShellBySession: new Map(),
    workerLastUsedAt: new Map(),
    retirePowerShell() {},
    callPowerShell: async () => ({ ok: true }),
    cancelElevatedSession: () => stopped,
    elevatedSessionIds: () => ['a'],
    sessionIdFor: (command) => command.session_id,
    releaseSessionState() {},
    invalidateWorkerGeneration() {},
    releaseCaptureSession() {},
    cleanupInput: () => cleaned,
    runCommand: async () => ({ text: '' }),
    recaptureRequiredReply: async () => null,
  });
  await host.claimComputerTargets({ session_id: 'a' }, ['hwnd:0x1']);
  const aborted = host.abortComputerSession({ action: 'session_abort', session_id: 'a' });
  await assert.rejects(host.claimComputerTargets({ session_id: 'b' }, ['hwnd:0x1']), /computer_cleanup_pending/);
  assert.throws(() => coordinator.resumeAfterUserTakeover(), /computer_cleanup_pending/);
  exitWorker(true);
  await new Promise((resolve) => setImmediate(resolve));
  assert.throws(() => coordinator.assertAutomationAllowed(), /computer_cleanup_pending/);
  cleanInput(true);
  await aborted;
  coordinator.resumeAfterUserTakeover();
  await host.claimComputerTargets({ session_id: 'b' }, ['hwnd:0x1']);
  coordinator.reset();
});

function latchedHost(latches) {
  const coordinator = new ComputerUseCoordinator();
  const host = createSessionLifecycle({
    coordinator,
    execution: createExecutionState(),
    powerShellBySession: new Map(),
    workerLastUsedAt: new Map(),
    retirePowerShell() {},
    callPowerShell: async () => ({ ok: true }),
    cancelElevatedSession: async () => true,
    elevatedSessionIds: () => (latches.elevated ? ['a'] : []),
    sessionIdFor: (command) => command.session_id,
    releaseSessionState() {},
    invalidateWorkerGeneration() {},
    releaseCaptureSession() {},
    waitForResidentWorkersExit: async () => true,
    cleanupInput: async () => true,
    hasUnconfirmedBackgroundInput: () => latches.background,
    clearUnconfirmedBackgroundInput: () => {
      latches.background = false;
    },
    releaseUnconfirmedElevated: () => {
      latches.elevated = false;
    },
    runCommand: async () => ({ text: '' }),
    recaptureRequiredReply: async () => null,
  });
  coordinator.pauseForUser('user_stop', ['a']);
  coordinator.beginCleanup('background')(false);
  return { host, coordinator };
}

test('a user Stop clears background and elevated unconfirmed latches after a confirmed sweep', async () => {
  const latches = { background: true, elevated: true };
  const { host, coordinator } = latchedHost(latches);
  // The original abort already latched; the user's Stop is the later recovery.
  await assert.rejects(host.abortComputerSession({ action: 'session_abort', session_id: 'a' }));
  // The abort of the latched session re-pauses (a newer takeover generation);
  // one press still clears the latches and hands the desktop back.
  await host.stopAllComputerSessions();
  assert.deepEqual(latches, { background: false, elevated: false });
  assert.equal(coordinator.snapshot().cleanupState, 'ready');
  assert.equal(coordinator.snapshot().userControlActive, false);
});

test('a user Stop promotes a held elevated ledger and recovers it in the same cleanup', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-stop-ledger-'));
  try {
    const ledger = join(directory, 'held.ledger');
    await writeFile(ledger, '');
    const registry = createInactiveLedgerRegistry();
    const identity = { pid: 4242, startTicks: '100' };
    registry.hold(ledger, identity);
    // The launcher process: alive, then gone, then its PID reused.
    let startTicksOfPid = '100';
    let elevated = true;
    const seenByCleanup = [];
    const coordinator = new ComputerUseCoordinator();
    const host = createSessionLifecycle({
      coordinator,
      execution: createExecutionState(),
      powerShellBySession: new Map(),
      workerLastUsedAt: new Map(),
      retirePowerShell() {},
      callPowerShell: async () => ({ ok: true }),
      cancelElevatedSession: async () => true,
      elevatedSessionIds: () => (elevated ? ['a'] : []),
      sessionIdFor: (command) => command.session_id,
      releaseSessionState() {},
      invalidateWorkerGeneration() {},
      releaseCaptureSession() {},
      waitForResidentWorkersExit: async () => true,
      releaseUnconfirmedElevated: async () => {
        if (!(await registry.promoteGone((held) => processIdentityGone(held, async () => startTicksOfPid)))) {
          return false;
        }
        elevated = false;
        return true;
      },
      // Stands in for the cleanup process: it recovers what the pool offers.
      cleanupInput: async () => {
        const offered = registry.recoverable();
        seenByCleanup.push(...offered);
        for (const path of offered) registry.forget(path);
        return true;
      },
      runCommand: async () => ({ text: '' }),
      recaptureRequiredReply: async () => null,
    });
    coordinator.pauseForUser('user_stop', ['a']);
    coordinator.beginCleanup('background')(false);
    // Without the user's acknowledgement the held ledger is not offered.
    await assert.rejects(host.stopAllComputerSessions(false), /computer_abort_cleanup_unconfirmed/);
    assert.deepEqual(seenByCleanup, []);
    // Acknowledged, but the launcher process is still alive: stays latched.
    await assert.rejects(host.stopAllComputerSessions(), /computer_abort_cleanup_unconfirmed/);
    assert.deepEqual(seenByCleanup, []);
    assert.equal(elevated, true);
    // The PID now belongs to a different process: the original is gone.
    startTicksOfPid = '999';
    await host.stopAllComputerSessions();
    assert.deepEqual(seenByCleanup, [ledger]);
    assert.deepEqual(registry.recoverable(), []);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('authorization-change stop and the next agent command never clear the latches', async () => {
  const latches = { background: true, elevated: true };
  const { host } = latchedHost(latches);
  await assert.rejects(host.stopAllComputerSessions(false), /computer_abort_cleanup_unconfirmed|computer_background/);
  await assert.rejects(host.executeSerialized({ action: 'type', session_id: 'a' }), /computer_/);
  assert.deepEqual(latches, { background: true, elevated: true });
});
