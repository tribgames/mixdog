import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';

registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'electron'
      ? {
          url:
            'data:text/javascript,' +
            encodeURIComponent(`
        export const BrowserWindow = { getAllWindows: () => [] };
        export const screen = {};
      `),
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});
const { createCommandRouter } = await import('./command-router.ts');
const { createSequenceRunner } = await import('./sequence-runner.ts');
const { createExecutionState } = await import('./execution-state.ts');
const { createSessionState } = await import('../session/state.ts');

const windows = [{ id: 'hwnd:0x1', pid: 10, title: 'Fixture', width: 500, height: 300 }];
const scope = {
  primaryWindowId: 'hwnd:0x1',
  relatedWindowIds: ['hwnd:0x1'],
  observedAt: Date.now(),
  inputObservation: { ready: true, monitor: 'fixture', sequence: 0 },
};
// Native coordinates equal DIPs on macOS; the fixture's screen has no Linux
// scaling, so these host-level checks run where native points are known.
const NATIVE_POINTS_KNOWN = { skip: !['win32', 'darwin'].includes(process.platform) && 'Windows and macOS only' };

function fixture(replyFor) {
  const requests = [];
  const captures = [];
  const checkpoints = [];
  const claims = [];
  let separateReads = 0;
  let separateSettles = 0;
  let recoveries = 0;
  let aborted = false;
  const activeExecution = { sessionId: 'sequence-batch-test', aborted: false };
  const assertExecutionNotAborted = () => {
    if (aborted) throw new Error('computer_session_aborted: fixture stopped');
  };
  const host = {
    ...createExecutionState(),
    ...createSessionState({ callPowerShell: async () => ({ ok: true }) }),
    isObserveOnly: () => false,
    sessionIdFor: () => 'sequence-batch-test',
    framesBySession: new Map(),
    elementTargetsBySession: new Map(),
    observedWindowBySession: new Map(),
    lastCaptureBySession: new Map(),
    sessionRecoveryBySession: new Map(),
    assertExecutionNotAborted,
    resolveElementAliases: (command) => ({ ...command }),
    freshObservedWindowScope: () => scope,
    resolveInputTarget: async () => ({
      targetWindowId: 'hwnd:0x1',
      allowedWindowIds: ['hwnd:0x1'],
      observedScope: scope,
    }),
    claimComputerTargets: async (_, ids) => {
      claims.push(...ids);
    },
    executionContext: { getStore: () => activeExecution },
    readInputRecovery: async () => ({}),
    verifyInputRecovery: async () => {
      recoveries++;
      return { ok: true };
    },
    readWindowIntegrity: async () => ({ known: true, higher: false }),
    readComputerWindows: async () => {
      separateReads++;
      return windows;
    },
    settleWindowTransition: async () => {
      separateSettles++;
      return { transition: null, settleDelayMs: 150 };
    },
    captureAfterAction: async (_, windowId) => {
      assertExecutionNotAborted();
      captures.push(windowId);
      return { metadata: { ok: true }, image: { mimeType: 'image/jpeg', data: 'fixture' } };
    },
    callPowerShell: async (request) => {
      requests.push(request);
      const result = replyFor?.(request, requests.length, () => {
        aborted = true;
      });
      if (result) return result;
      const step = request.step || request;
      const delivered = { action: step.action, delivery: step.delivery, delivery_accepted: true, path: 'fixture' };
      return {
        id: requests.length,
        ok: true,
        result:
          request.action === 'sequence_step'
            ? {
                step_result: delivered,
                windows_before: windows,
                windows_after: windows,
                settle_delay_ms: 150,
                timings_ms: {
                  delivery_ms: 2,
                  before_windows_ms: 3,
                  after_windows_ms: 4,
                  settle_ms: 150,
                  backend_ms: 159,
                  settle_credit_ms: 0,
                },
              }
            : delivered,
      };
    },
  };
  const runner = createSequenceRunner({
    ...host,
    recordProgress: (completed, inFlight) => checkpoints.push({ completed, inFlight }),
    runCommand: (command) => router.runCommand(command),
  });
  const router = createCommandRouter({ ...host, runBoundedSequence: runner.runBoundedSequence });
  return {
    router,
    requests,
    captures,
    checkpoints,
    claims,
    counters: () => ({ separateReads, separateSettles, recoveries }),
  };
}

const command = {
  action: 'sequence',
  window_id: 'hwnd:0x1',
  steps: [
    { action: 'key', keys: '{TAB}' },
    { action: 'type', text: 'private fixture value' },
  ],
};

test(
  'failed or incomplete native step replies are never retried or followed by more input',
  NATIVE_POINTS_KNOWN,
  async () => {
    for (const response of [
      { id: 1, ok: false, error: 'computer_policy_expired: stopped before native dispatch' },
      { id: 1, ok: true, result: { step_result: { action: 'key' } } },
    ]) {
      const f = fixture(() => response);
      const payload = JSON.parse((await f.router.runCommand(command)).text);
      assert.equal(payload.completed, false);
      assert.equal(f.requests.length, 1);
      assert.deepEqual(
        payload.steps.map((step) => step.status),
        ['failed', 'skipped']
      );
    }
  }
);

test(
  'user input or cancellation during the native batch cannot dispatch a continuation',
  NATIVE_POINTS_KNOWN,
  async () => {
    const paused = fixture(() => ({ id: 1, ok: false, error: 'user_input_active: native input interrupted' }));
    const interrupted = JSON.parse((await paused.router.runCommand(command)).text);
    assert.equal(interrupted.code, 'user_input_active');
    assert.deepEqual(
      interrupted.steps.map((step) => step.status),
      ['uncertain', 'skipped']
    );
    assert.equal(paused.requests.length, 1);
    assert.deepEqual(paused.captures, ['hwnd:0x1'], 'the observation still follows the stopped sequence');
    const stopped = fixture((_, __, abort) => {
      abort();
    });
    await assert.rejects(stopped.router.runCommand(command), /computer_session_aborted/);
    assert.equal(stopped.requests.length, 1);
    assert.deepEqual(stopped.captures, []);
  }
);
