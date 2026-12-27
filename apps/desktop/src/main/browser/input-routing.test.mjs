import assert from 'node:assert/strict';
import test from 'node:test';
import { createBrowserInputDispatch } from './input-dispatch.ts';

function fixture() {
  let documentId = 'first';
  let hit = { frameId: 'child' };
  const frames = new Map([['session', { frameId: 'child' }]]);
  const sent = [];
  let lookups = 0;
  const guest = { isOffscreen: () => true, getZoomFactor: () => 1 };
  const dispatch = createBrowserInputDispatch({
    documentId: () => documentId,
    frames: () => frames,
    frameOffset: async () => ({ x: 100, y: 200 }),
    cdp: {
      call: async () => {
        lookups++;
        if (hit instanceof Error) throw hit;
        return hit;
      },
      guestDebugger: async () => ({}),
      sendCdpInput: async (_guest, _cdp, _method, input, _signal, session, guard) => {
        guard();
        sent.push({ ...input, session });
        return 'completed';
      },
    },
  });
  const send = (type, x = 120, y = 230, buttons = type === 'mouseReleased' ? 0 : 1, signal) =>
    dispatch(guest, 'Input.dispatchMouseEvent', { type, x, y, buttons, button: 'left' }, signal);
  return {
    send,
    sent,
    frames,
    lookups: () => lookups,
    hit: (value) => {
      hit = value;
    },
    navigate: () => {
      documentId = 'second';
    },
  };
}

test('lookup errors and cancellation remain failures and never dispatch input', async () => {
  for (const message of ['Target closed', 'Access denied', 'request timed out']) {
    const f = fixture();
    f.hit(new Error(message));
    await assert.rejects(f.send('mousePressed'), { message });
    assert.deepEqual(f.sent, []);
  }
  const f = fixture();
  f.hit(new Error('No node found at given location'));
  await assert.rejects(f.send('mousePressed', 10, 10, 1, AbortSignal.abort(new Error('cancelled'))), /cancelled/);
  assert.deepEqual(f.sent, []);
});

test('a changed document or detached iframe never redirects the rest of a gesture to another page', async () => {
  for (const change of [(f) => f.navigate(), (f) => f.frames.clear()]) {
    const f = fixture();
    await f.send('mousePressed');
    change(f);
    await assert.rejects(f.send('mouseReleased'), /page changed/);
    assert.equal(f.sent.length, 1);
  }
});
