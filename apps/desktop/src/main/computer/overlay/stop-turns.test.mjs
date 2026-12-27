import assert from 'node:assert/strict';
import test from 'node:test';
import { confirmComputerTurnsStopped } from './stop-turns.ts';

test('every owner receives Stop even when one abort fails; raw errors never reach the pill', async () => {
  const calls = [];
  await assert.rejects(
    confirmComputerTurnsStopped(['a', 'b'], async (id) => {
      calls.push(id);
      if (id === 'a') throw new Error('private runtime error');
    }),
    (error) => {
      assert.match(error.message, /computer_stop_unconfirmed/);
      assert.doesNotMatch(error.message, /private/);
      return true;
    }
  );
  assert.deepEqual(calls, ['a', 'b']);
  await confirmComputerTurnsStopped([], async () => {
    assert.fail('no owner to abort');
  });
});

test('a missing daemon reply expires and a late reply cannot turn the failure into success', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let finish;
  const pending = confirmComputerTurnsStopped(
    ['a'],
    () =>
      new Promise((resolve) => {
        finish = resolve;
      })
  );
  const rejected = assert.rejects(pending, /computer_stop_unconfirmed.*timed out/);
  t.mock.timers.tick(10_000);
  await rejected;
  finish();
  await assert.rejects(pending, /computer_stop_unconfirmed/);
});
