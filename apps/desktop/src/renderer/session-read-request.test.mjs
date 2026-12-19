import assert from 'node:assert/strict';
import test from 'node:test';
import { requestSessionRead } from './session-read-request.ts';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { beginSessionEntry, reportPaneEntry, reportSessionRead } from './session-read-diagnostics.ts';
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

test('a held IPC read records its wait, joins and later frame without changing retry behavior', async (t) => {
  let now = 0,
    calls = 0,
    traceId;
  t.mock.method(performance, 'now', () => now);
  const pending = Promise.withResolvers();
  const records = fixture(t, (_id, _limit, trace) => {
    calls++;
    traceId = trace;
    return pending.promise;
  });
  const first = requestSessionRead('trace_pending');
  now = 15_000;
  reportSessionRead('trace_pending', 'wait-expired', { hasLane: false });
  assert.equal(requestSessionRead('trace_pending'), first);
  assert.equal(calls, 1);
  assert.equal(records.find((r) => r.stage === 'wait-expired').elapsedMs, 15_000);
  now = 60_000;
  pending.resolve(true);
  assert.equal(await first, true);
  assert.equal(records.find((r) => r.stage === 'request-result').hasLane, false);
  const beforeStaleFrame = records.length;
  defaultSessionLaneStore.apply({
    sessionId: 'trace_pending',
    readTraceId: 'older-read',
    frameSource: 'replay',
    snapshot: { sessionId: 'trace_pending', items: [] },
  });
  assert.equal(records.length, beforeStaleFrame, 'a different read id must not claim this request arrival');
  defaultSessionLaneStore.apply({
    sessionId: 'trace_pending',
    readTraceId: traceId,
    frameSource: 'replay',
    snapshot: { sessionId: 'trace_pending', items: [{ id: 'answer', kind: 'assistant', text: 'private answer' }] },
  });
  assert.deepEqual(
    records.map((r) => r.stage),
    ['request-start', 'wait-expired', 'request-joined', 'request-result', 'frame-received', 'frame-applied']
  );
  assert.ok(records.every((r) => r.traceId === traceId));
  assert.equal(records.at(-1).elapsedMs, 60_000);
  assert.equal(JSON.stringify(records).includes('private answer'), false);
  const count = records.length;
  defaultSessionLaneStore.apply({
    sessionId: 'trace_pending',
    frameSource: 'live',
    snapshot: { sessionId: 'trace_pending', items: [{ id: 'next', kind: 'assistant', text: 'next token' }] },
  });
  assert.equal(records.length, count, 'settled streaming traffic is not traced');
});

test('panes sharing a subscription finish independently and a left visit cannot claim a late frame', (t) => {
  const id = 'shared-entry';
  const records = fixture(t, async () => true);
  const left = beginSessionEntry(id, 'left', 1);
  const right = beginSessionEntry(id, 'right', 1);
  t.after(right);
  left();
  const back = beginSessionEntry(id, 'left', 2);
  t.after(back);
  reportPaneEntry(id, 'left', 1, 'entry-visible');
  const apply = (text) =>
    defaultSessionLaneStore.apply({
      sessionId: id,
      frameSource: 'live',
      snapshot: { sessionId: id, items: [{ id: 'r', kind: 'assistant', text }] },
    });
  apply('private reply');
  reportPaneEntry(id, 'right', 1, 'entry-visible');
  apply('private update');
  reportPaneEntry(id, 'left', 2, 'entry-visible');
  const count = records.length;
  apply('more tokens');
  assert.equal(records.length, count);
  const starts = records.filter((r) => r.stage === 'entry-start');
  assert.equal(new Set(starts.map((r) => r.traceId)).size, 3);
  const completed = ['entry-start', 'frame-received', 'frame-applied', 'entry-visible'];
  assert.deepEqual(
    starts.map(({ traceId }) => records.filter((r) => r.traceId === traceId).map((r) => r.stage)),
    [['entry-start', 'entry-left'], completed, completed]
  );
  assert.ok(!JSON.stringify(records).includes('private'));
});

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

test('read failures are recorded as failures and keep the existing bounded attempt count', async (t) => {
  let calls = 0;
  const records = fixture(t, async () => {
    calls++;
    throw new Error('private provider error');
  });
  window.setTimeout = (callback, ms) => {
    if (ms === 120) {
      queueMicrotask(callback);
      return 0;
    }
    return setTimeout(callback, ms);
  };
  assert.equal(await requestSessionRead('trace_failed'), false);
  assert.equal(calls, 3);
  assert.deepEqual(
    records.filter((r) => r.stage === 'request-failed').map((r) => r.attempt),
    [1, 2, 3]
  );
  assert.equal(
    records.some((r) => r.stage === 'request-result'),
    false
  );
  assert.equal(JSON.stringify(records).includes('private provider error'), false);
});

test('a throwing renderer diagnostic sink does not change a successful read', async (t) => {
  fixture(t, async () => true);
  window.mixdogDesktop.rendererDiagnostic = () => {
    throw new Error('bridge unavailable');
  };
  assert.equal(await requestSessionRead('trace_sink_failure'), true);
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
