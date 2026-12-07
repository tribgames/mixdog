import assert from 'node:assert/strict';
import test from 'node:test';

import { createBrowserCommandRunner } from './agent-bridge.ts';

// The idle reclaim of background pages is owned by the browser host's own
// timer; the bridge connection coming and going must not start or stop one.
test('the command runner owns no timer: the bridge going inactive cannot stop the page reclaim', () => {
  const intervals = [];
  const original = globalThis.setInterval;
  globalThis.setInterval = (...args) => {
    intervals.push(args);
    return original(...args);
  };
  try {
    const runner = createBrowserCommandRunner({
      chains: new Map(),
      pendingReads: new Map(),
      visibleGuests: () => [],
      lifecycle: { attachDebuggerEagerly() {}, destroyAllBackgroundPages() {} },
    });
    runner.begin();
    runner.ready();
    runner.inactive();
    runner.ready();
  } finally {
    globalThis.setInterval = original;
  }
  assert.equal(intervals.length, 0);
});

test('the command runner skips beginTurn on turn-less commands and logs bridge turn begin/finish with turn numbers', async () => {
  const begins = [];
  const diagnostics = [];
  const runner = createBrowserCommandRunner({
    chains: new Map(),
    pendingReads: new Map(),
    execute: async () => ({ text: 'ok' }),
    beginTurn: (sessionId, turnId) => begins.push([sessionId, turnId]),
    finishTurn: () => 2,
    visibleGuests: () => [],
    lifecycle: { attachDebuggerEagerly() {}, destroyAllBackgroundPages() {} },
    onDiagnostic: (event, data) => diagnostics.push([event, data]),
  });
  const signal = new AbortController().signal;

  await runner.execute({ action: 'begin_turn', session_id: 'sess_home_agent-12c3dee5bf', turn_id: 7 }, signal);
  await runner.execute({ action: 'status', session_id: 'sess_home_agent-12c3dee5bf' }, signal);
  await runner.execute({ action: 'list_tabs', session_id: 'sess_home_agent-12c3dee5bf', turn_id: 0 }, signal);
  await runner.execute(
    { action: 'finish_turn', session_id: 'sess_home_agent-12c3dee5bf', turn_id: 7, aborted: false },
    signal
  );

  assert.deepEqual(begins, [['sess_home_agent-12c3dee5bf', 7]]);
  assert.deepEqual(diagnostics, [
    ['browser-bridge-turn-begin', { session: 'c3dee5bf', turn: 7 }],
    ['browser-bridge-turn-finish', { session: 'c3dee5bf', turn: 7, aborted: false, closed: 2 }],
  ]);
});
