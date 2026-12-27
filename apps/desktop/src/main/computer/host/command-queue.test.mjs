import assert from 'node:assert/strict';
import test from 'node:test';
import { createSessionLifecycle } from './session-lifecycle.ts';
import { createExecutionState } from './execution-state.ts';
import { ComputerUseCoordinator } from '../session/coordinator.ts';
import { buildRecaptureRequiredPayload } from '../observation/recapture.ts';
import { executeComputerSequenceSteps } from '../input/sequence.ts';
const turn = () => new Promise((resolve) => setImmediate(resolve));
function fixture(t, overrides = {}) {
  const coordinator = new ComputerUseCoordinator();
  const execution = createExecutionState();
  const calls = [];
  const host = createSessionLifecycle({
    coordinator,
    execution,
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
    cleanupInput: async () => true,
    runCommand: async (command) => {
      calls.push(command.action);
      return { text: command.action };
    },
    recaptureRequiredReply: async (command, error) => {
      const payload = buildRecaptureRequiredPayload(command.action, error, {
        ok: true,
        action: 'capture',
        window_id: 'hwnd:0x1',
        frame_id: 'fresh',
      });
      if (!payload) return null;
      calls.push('recapture');
      return { text: JSON.stringify(payload) };
    },
    ...overrides,
  });
  t.after(async () => {
    await host.stopAllComputerSessions();
    coordinator.reset();
  });
  return { coordinator, execution, host, calls };
}

test('a dispatched menu timeout survives worker cancellation without replay or recovery capture', async (t) => {
  let f;
  let dispatched = 0;
  f = fixture(t, {
    runCommand: async () => {
      dispatched++;
      f.host.onSessionWorkerRetired('a', undefined, true);
      throw new Error('computer_command_timeout: menu provider did not respond');
    },
  });
  await assert.rejects(
    f.host.executeSerialized({ action: 'invoke_menu', session_id: 'a' }),
    /computer_command_timeout: menu provider did not respond/
  );
  await f.host.waitForCleanup();
  assert.equal(dispatched, 1);
  assert.deepEqual(f.calls, []);
  f.coordinator.assertAutomationAllowed();
});

test('Stop cancels parked work even while its pause cleanup is still pending', { timeout: 3000 }, async (t) => {
  let clean;
  const f = fixture(t, {
    cleanupInput: () =>
      new Promise((resolve) => {
        clean = resolve;
      }),
  });
  const one = f.host.executeSerialized({ action: 'capture', session_id: 'a' });
  const two = f.host.executeSerialized({ action: 'type', session_id: 'a' });
  const results = Promise.allSettled([one, two]);
  f.host.takeOverComputer('user_pause');
  await turn();
  const stopped = f.host.stopAllComputerSessions();
  await turn();
  assert.deepEqual(
    (await results).map((result) => result.status),
    ['rejected', 'rejected']
  );
  assert.deepEqual(f.calls, []);
  clean(true);
  await stopped;
});

test('Stop cancels an in-flight mutation parked after user intervention', { timeout: 3000 }, async (t) => {
  let dispatch;
  const f = fixture(t, {
    runCommand: () =>
      new Promise((resolve) => {
        dispatch = () => resolve({ text: 'late' });
      }),
  });
  const request = f.host.executeSerialized({ action: 'type', session_id: 'a', window_id: 'hwnd:0x1' });
  const result = request.catch((error) => error);
  await turn();
  f.host.takeOverComputer('user_pause');
  dispatch();
  await f.host.waitForCleanup();
  await turn();
  await f.host.abortComputerSession({ action: 'session_abort', session_id: 'a' });
  assert.match(String(await result), /computer_session_aborted/);
  assert.deepEqual(f.calls, []);
});

test('recovery failure survives worker cancellation and remains blocked rather than replayed', {
  timeout: 3000,
}, async (t) => {
  let f;
  f = fixture(t, {
    runCommand: async () => {
      f.execution.executionContext.getStore().failureCode = 'input_recovery_unconfirmed';
      f.host.takeOverComputer('input_recovery_unconfirmed');
      throw new Error('computer_session_aborted: worker cancelled');
    },
  });
  await assert.rejects(
    f.host.executeSerialized({ action: 'sequence', session_id: 'a', window_id: 'hwnd:0x1' }),
    /input_recovery_unconfirmed/
  );
  await f.host.waitForCleanup();
  assert.equal(f.coordinator.snapshot().takeoverReason, 'input_recovery_unconfirmed');
  assert.equal(f.coordinator.snapshot().userControlActive, true);
  assert.deepEqual(f.calls, []);
});

test('a sequence step with unconfirmed input cleanup ends in the global takeover', {
  timeout: 3000,
}, async (t) => {
  const f = fixture(t, {
    runCommand: async () => {
      await executeComputerSequenceSteps([{ action: 'key' }, { action: 'click' }], 'hwnd:0x1', async () => {
        throw new Error('input_cleanup_unconfirmed: a key may still be held');
      });
      return { text: 'sequence completed' };
    },
  });
  await assert.rejects(
    f.host.executeSerialized({ action: 'sequence', session_id: 'a', window_id: 'hwnd:0x1' }),
    /input_cleanup_unconfirmed/
  );
  await f.host.waitForCleanup();
  assert.equal(f.coordinator.snapshot().takeoverReason, 'input_cleanup_unconfirmed');
});
