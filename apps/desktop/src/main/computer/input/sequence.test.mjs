import assert from 'node:assert/strict';
import test from 'node:test';
import { classifyComputerSequenceObservation, executeComputerSequenceSteps } from './sequence.ts';

test('a thrown sequence step becomes one failed row and skips every remaining step', async () => {
  const steps = [
    { action: 'click', window_id: 'hwnd:0x1' },
    { action: 'type', window_id: 'hwnd:0x1', text: 'value' },
    { action: 'key', window_id: 'hwnd:0x1', keys: '{ENTER}' },
  ];
  const result = await executeComputerSequenceSteps(steps, 'hwnd:0x1', async () => {
    throw new Error('foreground_unavailable: target could not be activated');
  });

  assert.equal(result.completedSteps, 0);
  assert.equal(result.stoppedReason, 'foreground_unavailable');
  assert.equal(result.finalWindowId, 'hwnd:0x1');
  assert.deepEqual(
    result.rows.map((row) => row.status),
    ['failed', 'skipped', 'skipped']
  );
  assert.equal(result.rows[0].code, 'foreground_unavailable');
  assert.match(result.rows[0].message, /target could not be activated/);
  assert.equal(result.rows[1].reason, 'foreground_unavailable');
  assert.ok(result.rows[0].timings_ms.execution_ms >= 0);
  assert.equal(result.rows[1].timings_ms, undefined);
});

test('native target errors keep their category and never execute a continuation', async () => {
  let dispatched = 0;
  const result = await executeComputerSequenceSteps(
    [{ action: 'click' }, { action: 'type', text: 'must not be sent' }],
    'hwnd:0x1',
    async () => {
      dispatched++;
      throw new Error('target_mismatch|frame point remains covered after exact target focus');
    }
  );
  assert.equal(dispatched, 1);
  assert.equal(result.stoppedReason, 'target_mismatch');
  assert.equal(result.rows[0].code, 'target_mismatch');
  assert.equal(result.rows[1].status, 'skipped');
});

test('a successful target transition counts the action and skips unsafe continuations', async () => {
  const steps = [
    { action: 'click', window_id: 'hwnd:0x1' },
    { action: 'type', window_id: 'hwnd:0x1', text: 'value' },
  ];
  const result = await executeComputerSequenceSteps(steps, 'hwnd:0x1', async () => ({
    ok: true,
    action: 'click',
    effect: 'confirmed',
    verdict: { decision: 'verify_fresh_state' },
    window_transition: {
      next_target: { id: 'hwnd:0x2' },
    },
  }));

  assert.equal(result.completedSteps, 1);
  assert.equal(result.stoppedReason, 'target_transition');
  assert.equal(result.finalWindowId, 'hwnd:0x2');
  assert.deepEqual(
    result.rows.map((row) => row.status),
    ['succeeded', 'skipped']
  );
});

test('semantic observation remains usable when only pixels are unavailable', () => {
  assert.deepEqual(
    classifyComputerSequenceObservation({
      ok: true,
      pixel_status: 'unavailable',
      returned_elements: 3,
    }),
    {
      unavailable: false,
      pixelUnavailable: true,
    }
  );
  assert.deepEqual(
    classifyComputerSequenceObservation({
      ok: false,
      pixel_status: 'unavailable',
      returned_elements: 0,
    }),
    {
      unavailable: true,
      pixelUnavailable: true,
    }
  );
});

test('executed steps expose distinct phase timings without copying arbitrary metadata', async () => {
  const result = await executeComputerSequenceSteps(
    [{ action: 'click' }, { action: 'type', text: 'private-value' }],
    'hwnd:0x1',
    async (_, index) => ({
      ok: true,
      delivery_accepted: true,
      cursor_feedback: {
        system_theme_applied: true,
        system_theme_restored: true,
        pointer_moved: index === 0,
        text: 'private-value',
        x: 123,
      },
      timings_ms: {
        delivery_ms: index + 1,
        settle_ms: 150,
        before_windows_ms: 3,
        after_windows_ms: 4,
        total_ms: 160 + index,
        private_text: 'private-value',
        screenshot_ms: Infinity,
        ocr_ms: -1,
      },
    })
  );
  assert.deepEqual(
    result.rows.map((row) => row.timings_ms.delivery_ms),
    [1, 2]
  );
  for (const row of result.rows) {
    assert.equal(row.timings_ms.settle_ms, 150);
    assert.equal(row.timings_ms.before_windows_ms, 3);
    assert.equal(row.timings_ms.after_windows_ms, 4);
    assert.ok(row.timings_ms.execution_ms >= 0);
    assert.equal(row.timings_ms.private_text, undefined);
    assert.equal(row.timings_ms.screenshot_ms, undefined);
    assert.equal(row.timings_ms.ocr_ms, undefined);
    assert.equal(row.delivery_accepted, true);
    assert.equal(row.cursor_feedback.system_theme_restored, true);
    assert.equal(row.cursor_feedback.text, undefined);
    assert.equal(row.cursor_feedback.x, undefined);
  }
});

test('user input interrupting a step stops the sequence there and keeps earlier rows', async () => {
  const checkpoints = [];
  const dispatched = [];
  const result = await executeComputerSequenceSteps(
    [{ action: 'click' }, { action: 'type' }, { action: 'key' }],
    'hwnd:0x1',
    async (_, index) => {
      dispatched.push(index);
      if (index === 1) throw new Error('user_input_active: interrupted');
      return { ok: true };
    },
    (completed) => checkpoints.push(completed)
  );
  assert.deepEqual(checkpoints, [1]);
  assert.deepEqual(dispatched, [0, 1]);
  assert.equal(result.completedSteps, 1);
  assert.equal(result.stoppedReason, 'user_input_active');
  assert.deepEqual(
    result.rows.map((row) => row.status),
    ['succeeded', 'uncertain', 'skipped']
  );
  assert.equal(result.rows[1].code, 'user_input_active');
  assert.equal(result.rows[1].input_may_have_executed, true);
  assert.equal(result.rows[1].verdict.recommended, 'recapture');
});

test('an unconfirmed input cleanup in a step aborts the sequence instead of becoming a row', async () => {
  const checkpoints = [];
  await assert.rejects(
    executeComputerSequenceSteps(
      [{ action: 'click' }, { action: 'key' }, { action: 'click' }],
      'hwnd:0x1',
      async (_, index) => {
        if (index === 1) throw new Error('input_cleanup_unconfirmed: a key may still be held');
        return { ok: true };
      },
      (completed) => checkpoints.push(completed)
    ),
    /^Error: input_cleanup_unconfirmed:/
  );
  assert.deepEqual(checkpoints, [1]);
});

test('an observer outage in a step fails that row instead of taking the desktop', async () => {
  const result = await executeComputerSequenceSteps([{ action: 'click' }, { action: 'key' }], 'hwnd:0x1', async () => ({
    ok: false,
    code: 'input_observation_unavailable',
    message: 'observer lost',
  }));
  assert.deepEqual(
    result.rows.map((row) => row.status),
    ['failed', 'skipped']
  );
});

test('every global-takeover code in a step reaches the takeover, thrown or returned', async () => {
  const code = 'input_cleanup_unconfirmed';
  for (const thrown of [true, false]) {
    await assert.rejects(
      executeComputerSequenceSteps([{ action: 'click' }, { action: 'key' }], 'hwnd:0x1', async (_, index) => {
        if (index === 0) return { ok: true };
        if (thrown) throw new Error(`${code}: observer lost`);
        return { ok: false, code, message: 'observer lost' };
      }),
      new RegExp(`^Error: ${code}:`),
      `${code} ${thrown ? 'thrown' : 'returned'}`
    );
  }
});

test('a step reply refusing on user input without sending any is failed, not uncertain', async () => {
  const result = await executeComputerSequenceSteps([{ action: 'click' }, { action: 'key' }], 'hwnd:0x1', async () => ({
    ok: false,
    code: 'user_input_active',
    effect: 'unverifiable',
  }));
  assert.deepEqual(
    result.rows.map((row) => row.status),
    ['failed', 'skipped']
  );
  assert.equal(result.stoppedReason, 'user_input_active');
});

test('possibly partial background input is retained as uncertain and stops all follow-up steps', async () => {
  let calls = 0;
  const result = await executeComputerSequenceSteps([{ action: 'key' }, { action: 'click' }], 'hwnd:0x1', async () => {
    calls++;
    return {
      ok: false,
      code: 'background_target_hung',
      delivery_accepted: null,
      input_may_have_executed: true,
      effect: 'unverifiable',
    };
  });
  assert.equal(calls, 1);
  assert.equal(result.rows[0].status, 'uncertain');
  assert.equal(result.rows[0].delivery_accepted, null);
  assert.equal(result.rows[0].input_may_have_executed, true);
  assert.equal(result.rows[1].status, 'skipped');
});

test('stale_frame and input_observation_unavailable recommend recapture', async () => {
  for (const [message, expectedCode] of [
    ['stale_frame: frame_id is required for pixel coordinates; capture with pixels (state, som, or vision) first', 'stale_frame'],
    ['frame_id is required for pixel coordinates', 'stale_frame'],
    ['input_observation_unavailable: capture a fresh foreground-ready observation before input', 'input_observation_unavailable'],
  ]) {
    const result = await executeComputerSequenceSteps([{ action: 'click' }], 'hwnd:0x1', async () => {
      throw new Error(message);
    });
    assert.equal(result.stoppedReason, expectedCode, message);
    assert.equal(result.rows[0].code, expectedCode, message);
    assert.deepEqual(result.rows[0].verdict, { decision: 'escalate', recommended: 'recapture' }, message);
  }
});
