import assert from 'node:assert/strict';
import test from 'node:test';

import { bounded } from './cdp-bounded.ts';
import { createUserWait } from './user-wait.ts';

const never = () => new Promise(() => {});

test('the ceiling still ends a command that overruns it, calling the cancel hook once', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  for (const [name, wait] of [
    ['a wait nobody opened', createUserWait()],
    ['no user wait', undefined],
  ]) {
    let timedOut = 0;
    const outcome = assert.rejects(
      bounded(never(), 42_000, 'browser click', undefined, () => (timedOut += 1), wait),
      /browser click timed out after 42000ms/,
      name
    );
    t.mock.timers.tick(41_999);
    assert.equal(timedOut, 0, name);
    t.mock.timers.tick(1);
    await outcome;
    assert.equal(timedOut, 1, name);
  }
});

test('stopping the command settles it at once while the card is open, and leaves nothing subscribed', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1_000_000 });
  const wait = createUserWait();
  let listeners = 0;
  const subscribe = wait.subscribe;
  wait.subscribe = (listener) => {
    listeners += 1;
    const stop = subscribe(listener);
    return () => {
      listeners -= 1;
      stop();
    };
  };
  const controller = new AbortController();
  const stopped = new Error('stopped by the user');
  const outcome = assert.rejects(
    bounded(never(), 42_000, 'browser submit', controller.signal, undefined, wait),
    (error) => error === stopped
  );
  wait.begin();
  assert.equal(listeners, 1);
  t.mock.timers.tick(10 * 60_000);
  controller.abort(stopped);
  await outcome;
  assert.equal(listeners, 0);
});
