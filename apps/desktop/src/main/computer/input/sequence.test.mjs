import assert from 'node:assert/strict';
import test from 'node:test';
import { executeComputerSequenceSteps } from './sequence.ts';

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
