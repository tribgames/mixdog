import assert from 'node:assert/strict';
import { test } from 'node:test';
import { interfaceStaysHung, normalizeRendererDiagnostic, rendererRecoveryDecision } from './renderer-recovery.ts';

test('a renderer the system ended is reloaded, and one that keeps ending is offered a reload', () => {
  // out of memory, the OS ends the renderer: Electron reports it killed or evicted, not crashed
  for (const reason of ['killed', 'memory-eviction', 'oom', 'crashed']) {
    assert.equal(rendererRecoveryDecision([], reason, 1_000).action, 'reload', reason);
  }
  assert.equal(rendererRecoveryDecision([1_000, 2_000], 'killed', 3_000).action, 'prompt');
  // an interface that hangs on every load is ended every 45 s
  assert.equal(rendererRecoveryDecision([1_000, 46_000], 'crashed', 91_000).action, 'prompt');
  assert.equal(rendererRecoveryDecision([1_000, 46_000], 'crashed', 300_000).action, 'reload');
  assert.equal(rendererRecoveryDecision([], 'clean-exit', 1_000).action, 'none');
});

test('an interface reported as unresponsive is hung only when its own frame answers nothing for the whole wait', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  // a framed page is what does not answer: the interface runs the script at once
  assert.equal(await interfaceStaysHung(async () => 0), false);
  // the interface ended while it was asked
  assert.equal(await interfaceStaysHung(async () => Promise.reject(new Error('gone'))), false);
  assert.equal(
    await interfaceStaysHung(() => {
      throw new Error('disposed');
    }),
    false
  );

  // each question of a hung interface, and the turn in which the wait for it ran out
  const ask = () => {
    const asked = [];
    const verdict = interfaceStaysHung(() => new Promise((resolve) => asked.push(resolve)));
    const runOut = async () => {
      t.mock.timers.tick(15_000);
      await new Promise(setImmediate);
    };
    return { asked, verdict, runOut };
  };
  const late = ask();
  await late.runOut();
  assert.equal(late.asked.length, 2, 'a wait that ran out is asked again');
  late.asked[1](0);
  assert.equal(await late.verdict, false, 'an interface that came back is left alone');

  const hung = ask();
  await hung.runOut();
  await hung.runOut();
  assert.equal(await hung.verdict, true);
});

test('a crash report carries no free text', () => {
  const details = normalizeRendererDiagnostic({
    phase: 'boundary',
    errorName: 'TypeError',
    fingerprint: 'deadbeef',
    message: 'user@example.com opened C:\\Secret\\file.txt',
  });
  assert.equal(details.message, undefined);
});
