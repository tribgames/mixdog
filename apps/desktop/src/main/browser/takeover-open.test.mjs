import assert from 'node:assert/strict';
import test from 'node:test';
import { setImmediate as tick } from 'node:timers/promises';
import { beginComputerOperation } from '../human-only-approval.ts';
import { createTakeoverGate } from '../takeover-gate.ts';

const login = (id = 't1') => ({
  id,
  kind: 'takeover',
  takeover: { surface: 'browser', purpose: 'login', url: 'https://opendart.fss.or.kr/login', instructions: 'Sign in' },
});

test("one session's pending login takeover never stops another session's Browser Use", async () => {
  const gate = createTakeoverGate(() => {
    throw new Error('a browser takeover never holds the screen');
  });
  const otherInFlight = gate.beginOperation('B');
  const ownInFlight = gate.beginOperation('A');
  const ready = gate.ready('A', 't1');
  assert.equal(gate.onSessionState({ sessionId: 'A', snapshot: { toolApproval: login() } }), 'browser');
  assert.equal(otherInFlight.signal.aborted, false, "B's running command keeps going");
  assert.equal(ownInFlight.signal.aborted, true, "A's running command is suppressed");
  ownInFlight.release();
  assert.equal(await ready, true, "A's takeover is ready without waiting for B");
  const next = gate.beginOperation('B');
  assert.equal(next.signal.aborted, false);
  gate.assertFree('B');
  next.release();
  otherInFlight.release();
  // The session that asked stays held, and is told what it waits on.
  for (const refuse of [() => gate.beginOperation('A'), () => gate.assertFree('A')]) {
    assert.throws(refuse, (error) => {
      assert.match(error.message, /sign-in on opendart\.fss\.or\.kr/);
      assert.match(error.message, /shown a card/);
      return true;
    });
  }
  gate.onSessionState({ sessionId: 'A', snapshot: { toolApproval: null } });
  gate.beginOperation('A').release();
  gate.dispose();
});

test('a screen takeover that ends while still draining or queued gives up the screen', async () => {
  const gate = createTakeoverGate();
  const screen = (id) => ({ id, kind: 'takeover', takeover: { surface: 'computer', target: 'Solve the CAPTCHA' } });
  // Draining: the session's command was aborted but never returns.
  const stuck = gate.beginOperation('C');
  const ready = gate.ready('C', 'c1');
  gate.onSessionState({ sessionId: 'C', snapshot: { toolApproval: screen('c1') } });
  await tick();
  assert.throws(() => beginComputerOperation(), /human-only approval is pending/, 'held while it drains');
  gate.onSessionState({ sessionId: 'C', snapshot: { toolApproval: null } });
  await tick();
  assert.equal(gate.pending(), 0);
  assert.equal(await ready, false);
  beginComputerOperation()();
  stuck.release();
  // Queued behind a running Computer Use operation, then settled.
  const running = beginComputerOperation();
  gate.onSessionState({ sessionId: 'D', snapshot: { toolApproval: screen('d1') } });
  await tick();
  gate.onSessionState({ sessionId: 'D', snapshot: { toolApproval: null } });
  await tick();
  running();
  await tick();
  beginComputerOperation()();
  gate.dispose();
});

test('human control is ready only after new commands are refused and in-flight commands are aborted and drained', async () => {
  let enterHold;
  const holdEntered = new Promise((resolve) => {
    enterHold = resolve;
  });
  // The hold enters only once Computer Use has drained (human-only-approval.ts).
  const gate = createTakeoverGate(async (work) => {
    await holdEntered;
    return work();
  });
  const inFlight = gate.beginOperation('s1');
  let ready = null;
  void gate.ready('s1', 't1').then((value) => {
    ready = value;
  });
  const takeover = { id: 't1', kind: 'takeover', takeover: { surface: 'computer', instructions: 'Solve the CAPTCHA' } };
  assert.equal(gate.onSessionState({ sessionId: 's1', snapshot: { toolApproval: takeover } }), 'computer');
  assert.throws(() => gate.beginOperation('s1'), /taken over/, 'new commands are refused at once');
  const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
  await tick();
  assert.equal(ready, null, 'a screen takeover is not ready while Computer Use drains');
  enterHold();
  await tick();
  assert.equal(inFlight.signal.aborted, true, 'the in-flight command is suppressed');
  assert.equal(ready, null, 'not ready until it has drained');
  inFlight.release();
  await tick();
  assert.equal(ready, true);
  // A takeover that ends before it is ready never reports ready.
  const second = createTakeoverGate(() => new Promise(() => {}));
  second.onSessionState({ sessionId: 's2', snapshot: { toolApproval: { ...takeover, id: 't2' } } });
  const pending = second.ready('s2', 't2');
  second.onSessionState({ sessionId: 's2', snapshot: { toolApproval: null } });
  assert.equal(await pending, false);
  gate.dispose();
});
