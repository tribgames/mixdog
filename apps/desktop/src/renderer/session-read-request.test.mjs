import assert from 'node:assert/strict';
import test from 'node:test';
import { requestSessionRead } from './session-read-request.ts';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { TRANSCRIPT_READ_TIMEOUT_MS } from '../shared/transcript-read-policy.ts';

function fixture(t, prefetchSession) {
  const prior = Object.getOwnPropertyDescriptor(globalThis, 'window');
  const records = [];
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: {
      setTimeout,
      clearTimeout,
      mixdogDesktop: {
        prefetchSession,
        rendererDiagnostic: (entry) => records.push(entry),
      },
    },
  });
  defaultSessionLaneStore.clear();
  t.after(() => {
    defaultSessionLaneStore.clear();
    if (prior) Object.defineProperty(globalThis, 'window', prior);
    else delete globalThis.window;
  });
  return records;
}

test('Retry resyncs after an acknowledged read when only provisional paint is present', async (t) => {
  const id = 'preview-retry';
  const recovered = [];
  fixture(t, async () => true);
  defaultSessionLaneStore.seedPreview(id, {
    sessionId: id,
    items: [{ id: 'preview', kind: 'user', text: 'Stored preview' }],
  });
  window.mixdogDesktop.resyncSessionState = (sessionId) => {
    recovered.push(sessionId);
    defaultSessionLaneStore.apply({
      sessionId,
      frameSource: 'live',
      snapshot: { sessionId, items: [{ id: 'authoritative', kind: 'user', text: 'Live transcript' }] },
    });
  };
  assert.equal(await requestSessionRead(id), true);
  assert.deepEqual(recovered, [id]);
  assert.equal(defaultSessionLaneStore.get(id).items[0].text, 'Live transcript');
});

test('an expired read releases Retry and its late completion cannot retire the replacement', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const old = Promise.withResolvers();
  const replacement = Promise.withResolvers();
  let calls = 0;
  const records = fixture(t, () => (++calls === 1 ? old : replacement).promise);
  const first = requestSessionRead('trace_expired');
  assert.equal(requestSessionRead('trace_expired'), first);
  t.mock.timers.tick(TRANSCRIPT_READ_TIMEOUT_MS);
  assert.equal(await first, false);
  const next = requestSessionRead('trace_expired');
  assert.notEqual(next, first);
  assert.equal(calls, 2);
  old.resolve(false);
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(requestSessionRead('trace_expired'), next);
  assert.equal(calls, 2, 'an expired operation must not start another attempt');
  replacement.resolve(true);
  assert.equal(await next, true);
  assert.equal(records.filter((r) => r.stage === 'wait-expired').length, 1);
});

test('an accepted read with no baseline requests a targeted replay, not another storage read', async (t) => {
  let calls = 0;
  fixture(t, async () => {
    calls++;
    return true;
  });
  const replays = [];
  window.mixdogDesktop.resyncSessionState = (sessionId) => {
    replays.push(sessionId);
    defaultSessionLaneStore.apply({
      sessionId,
      frameSource: 'replay',
      snapshot: { sessionId, items: [{ id: 'answer', kind: 'assistant', text: 'restored' }] },
    });
  };
  assert.equal(await requestSessionRead('trace_missing_baseline'), true);
  assert.equal(await requestSessionRead('trace_missing_baseline'), true);
  assert.equal(calls, 1);
  assert.deepEqual(replays, ['trace_missing_baseline']);
  assert.equal(defaultSessionLaneStore.get('trace_missing_baseline').items[0].text, 'restored');
});
