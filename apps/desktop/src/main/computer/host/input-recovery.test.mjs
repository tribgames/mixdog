import assert from 'node:assert/strict';
import test from 'node:test';
import { createInputResolution } from './input-resolution.ts';

const original = {
  targetWindowId: 'hwnd:0x1',
  foregroundWindowId: 'hwnd:0x2',
  restoreWindowId: 'hwnd:0x2',
  restoreOwnerWindowId: '',
  cursorX: 10,
  cursorY: 20,
  inputTick: 100,
  inputObserverReady: true,
  inputMonitorId: 'monitor-a',
  inputUserSequence: 0,
};
const state = {
  target_window_id: 'hwnd:0x1',
  foreground_window_id: 'hwnd:0x1',
  cursor_x: 10,
  cursor_y: 20,
  input_tick: 100,
  synthetic_input: false,
  foreground_within_target: true,
  input_observer_ready: true,
  input_monitor_id: 'monitor-a',
  input_user_sequence: 0,
};

test('user input after dispatch is preserved rather than restored over', async () => {
  const calls = [];
  const resolver = createInputResolution({
    sessionIdFor: () => 'test',
    callPowerShell: async (request) => {
      calls.push(request);
      return { ok: true, result: { ...state, cursor_x: 300, cursor_y: 400, input_tick: 200, input_user_sequence: 1 } };
    },
  });
  const result = await resolver.verifyInputRecovery({ action: 'click' }, 'hwnd:0x1', original, {});
  assert.equal(result.ok, false);
  assert.equal(result.user_control, true);
  assert.equal(result.recovery_skipped, true);
  assert.deepEqual(
    calls.map((call) => call.action),
    ['input_recovery_state']
  );
});

test('own input after physical intervention cannot erase that intervention', async () => {
  const calls = [];
  const resolver = createInputResolution({
    sessionIdFor: () => 'test',
    callPowerShell: async (request) => {
      calls.push(request);
      return { ok: true, result: { ...state, synthetic_input: true, input_user_sequence: 2 } };
    },
  });
  const result = await resolver.verifyInputRecovery(
    { action: 'key', delivery: 'foreground' },
    'hwnd:0x1',
    original,
    {}
  );
  assert.equal(result.user_control, true);
  assert.equal(calls.length, 1);
});
