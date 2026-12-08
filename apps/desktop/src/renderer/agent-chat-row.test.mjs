import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver'],
});

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const {
  AgentRoutineCard,
  LIVE_RUN_AT_MAX_ENTRIES,
  LIVE_RUN_AT_ORPHAN_TTL_MS,
  _clearLiveRunAtForTest,
  _liveRunAtSizeForTest,
  pruneLiveRunAt,
} = await import('./agent-chat-row.tsx');
const { _runIdleReclaimForTest } = await import('./idle-reclaim.ts');

const runningItem = (runId) => ({
  kind: 'notice',
  text: '',
  routine: { kind: 'schedule', name: 'brief', status: 'running', runId },
});

const finishedItem = (runId, at = 0) => ({
  kind: 'notice',
  ...(at > 0 ? { at } : {}),
  text: '',
  routine: { kind: 'schedule', name: 'brief', status: 'completed', runId, summary: 'done' },
});

test('liveRunAt preserves live timestamp across virtual unmount/remount, cleans up on run end, and bounds orphaned entries', async (t) => {
  _clearLiveRunAtForTest();
  t.after(() => _clearLiveRunAtForTest());

  let fakeNow = Date.UTC(2026, 5, 1, 10, 0, 0);
  t.mock.method(Date, 'now', () => fakeNow);

  const host = document.createElement('div');
  document.body.append(host);
  let root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });

  // 1. Live run without item.at records initial timestamp and keeps it across virtual unmount + remount.
  await act(async () =>
    root.render(React.createElement(AgentRoutineCard, { runs: [runningItem('run-live')], sessionId: 'sess-1' }))
  );
  const initialTime = host.querySelector('.mx-routine-time')?.textContent;
  assert.ok(initialTime);
  assert.equal(_liveRunAtSizeForTest(), 1);

  // Virtual row unmounts while scrolled away; time advances 15 minutes.
  await act(async () => root.unmount());
  assert.equal(_liveRunAtSizeForTest(), 1, 'virtual unmount must not drop liveRunAt');
  fakeNow += 15 * 60_000;

  // Remounting the still-live run must display the exact same original time, not regenerated Date.now().
  root = createRoot(host);
  await act(async () =>
    root.render(React.createElement(AgentRoutineCard, { runs: [runningItem('run-live')], sessionId: 'sess-1' }))
  );
  assert.equal(
    host.querySelector('.mx-routine-time')?.textContent,
    initialTime,
    'scrolling back to a live run keeps its original displayed time'
  );

  // 2. When the run finishes (either with item.at or non-running status), its liveRunAt entry is cleaned up.
  await act(async () =>
    root.render(
      React.createElement(AgentRoutineCard, {
        runs: [finishedItem('run-live', fakeNow)],
        sessionId: 'sess-1',
      })
    )
  );
  assert.equal(_liveRunAtSizeForTest(), 0, 'completed run with timestamp deletes liveRunAt entry');

  await act(async () =>
    root.render(React.createElement(AgentRoutineCard, { runs: [runningItem('run-no-at')], sessionId: 'sess-1' }))
  );
  assert.equal(_liveRunAtSizeForTest(), 1);
  await act(async () =>
    root.render(React.createElement(AgentRoutineCard, { runs: [finishedItem('run-no-at', 0)], sessionId: 'sess-1' }))
  );
  assert.equal(_liveRunAtSizeForTest(), 0, 'non-running routine cleans up liveRunAt even without item.at');

  // 3. Orphaned unmounted runs are bounded by LIVE_RUN_AT_MAX_ENTRIES and stale TTL without touching mounted live runs.
  const activeHost = document.createElement('div');
  document.body.append(activeHost);
  const activeRoot = createRoot(activeHost);
  t.after(async () => {
    await act(async () => activeRoot.unmount());
    activeHost.remove();
  });

  await act(async () =>
    activeRoot.render(
      React.createElement(AgentRoutineCard, { runs: [runningItem('still-mounted')], sessionId: 'sess-active' })
    )
  );
  const mountedTime = activeHost.querySelector('.mx-routine-time')?.textContent;

  for (let i = 0; i < LIVE_RUN_AT_MAX_ENTRIES + 40; i += 1) {
    fakeNow += 1_000;
    await act(async () =>
      root.render(React.createElement(AgentRoutineCard, { runs: [runningItem(`orphan-${i}`)], sessionId: 'sess-old' }))
    );
  }
  await act(async () => root.unmount());
  root = createRoot(host);
  pruneLiveRunAt(undefined, fakeNow);
  assert.ok(
    _liveRunAtSizeForTest() <= LIVE_RUN_AT_MAX_ENTRIES,
    'orphaned liveRunAt entries stay bounded at LIVE_RUN_AT_MAX_ENTRIES'
  );

  // Advancing past orphan TTL + idle reclaim removes all unmounted orphans while preserving the mounted live run.
  fakeNow += LIVE_RUN_AT_ORPHAN_TTL_MS + 1;
  _runIdleReclaimForTest();
  assert.equal(_liveRunAtSizeForTest(), 1, 'idle reclaim removes stale orphans while keeping mounted live run');

  await act(async () =>
    activeRoot.render(
      React.createElement(AgentRoutineCard, { runs: [runningItem('still-mounted')], sessionId: 'sess-active' })
    )
  );
  assert.equal(
    activeHost.querySelector('.mx-routine-time')?.textContent,
    mountedTime,
    'mounted live run keeps its original timestamp after orphan cleanup'
  );
});
