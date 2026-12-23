import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { CompletionStatus, backgroundWorkCounts } from './transcript-status';
import { EMPTY_SNAPSHOT } from './desktop-types';
import {
  contextSlice,
  desktopConversationShellSnapshotsEqual,
  goalIslandSlice,
  jobsSlice,
  paneConversationView,
  usageSlice,
} from './desktop-snapshot-store';
import { createSessionLaneStore, useSessionLane } from './session-lane-store';
import { withSessionWork, workOf } from './test-support/session-work.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const item = { kind: 'turndone', status: 'complete', toolCount: 2, elapsedMs: 12_000 };
test('a restore or route limit alone invalidates its pane selection', () => {
  const before = { sessionId: 's', items: [item] };
  const restore = { id: 'cancelled', ids: ['p'], text: 'draft', device: '', at: 1 };
  assert.equal(desktopConversationShellSnapshotsEqual(before, { ...before, promptRestore: restore }), false);
  assert.equal(contextSlice.equal(before, { ...before, contextTokens: 32000 }), false);
  assert.equal(contextSlice.equal(before, { ...before, rawContextWindow: 32000 }), false);
});
test('a streaming spinner sample leaves the shell and every readout; a new activity reaches the shell', () => {
  const working = { active: true, mode: 'responding', startedAt: 100, outputTokens: 1 };
  const before = { sessionId: 's', busy: true, items: [item], spinner: working };
  const sample = { ...before, spinner: { ...working, outputTokens: 2 } };
  assert.equal(desktopConversationShellSnapshotsEqual(before, sample), true);
  for (const slice of [contextSlice, goalIslandSlice, jobsSlice, usageSlice]) {
    assert.equal(slice.equal(slice.select(before), slice.select(sample)), true);
  }
  assert.equal(
    desktopConversationShellSnapshotsEqual(before, { ...before, spinner: { ...working, startedAt: 200 } }),
    false
  );
  assert.equal(
    desktopConversationShellSnapshotsEqual(before, { ...before, spinner: { ...working, active: false } }),
    false
  );
  assert.equal(desktopConversationShellSnapshotsEqual(before, { ...before, spinner: null }), false);
});
test('the pane keeps the open loop, and its shell hears a loop start the spinner alone changes', () => {
  const working = { active: true, mode: 'responding', startedAt: 100 };
  const loop = { startedAt: 50, turnId: 't1', running: 2, queued: 0, shells: 0, reports: 0 };
  const before = { sessionId: 's', busy: true, items: [item], spinner: working, turnLoop: loop };
  const view = paneConversationView({ ...before, ...workOf({ shell: 1, agent: 2 }), agentJobs: [], progressHint: {} });
  assert.deepEqual(
    view,
    { ...before, turnLoop: { startedAt: 50, turnId: 't1' } },
    'the pane’s view keeps the open loop, and nothing its shell does not hear'
  );
  assert.equal(
    desktopConversationShellSnapshotsEqual(before, { ...before, spinner: { ...working, loopStartedAt: 50 } }),
    false
  );
  assert.equal(desktopConversationShellSnapshotsEqual(before, { ...before, turnLoop: { ...loop } }), true, 'a copy');
  // What the loop waits on is heard by the footer that names it.
  const reported = { ...before, turnLoop: { ...loop, running: 0, reports: 2 } };
  assert.equal(desktopConversationShellSnapshotsEqual(before, reported), true);
  const later = { ...before, turnLoop: { ...loop, startedAt: 60 } };
  assert.equal(desktopConversationShellSnapshotsEqual(before, later), false, 'another loop');
  assert.equal(desktopConversationShellSnapshotsEqual(before, { ...before, turnLoop: null }), false);
});

const render = (work) => {
  document.body.innerHTML = renderToStaticMarkup(
    withSessionWork(item, workOf(work), React.createElement(CompletionStatus, { item }))
  );
  return document.querySelector('.turn-status');
};

test('latest completion waits on background work, then returns to completed in place', () => {
  const { restore } = installTestDom(null, { globals: { React } });
  try {
    const waiting = render({ shell: 2, agent: 1 });
    assert.ok(waiting.classList.contains('waiting'));
    assert.equal(waiting.querySelectorAll('.turn-status-dots > span').length, 3);
    assert.ok(!waiting.querySelector('svg'));
    assert.equal(waiting.textContent, 'Waiting on 2 shell jobs · 1 agents');
    assert.equal(render({ shell: 1 }).textContent, 'Waiting on 1 shell jobs');
    assert.equal(render({ agent: 1 }).textContent, 'Waiting on 1 agents');

    const done = render({});
    assert.ok(!done.classList.contains('waiting'));
    assert.ok(done.classList.contains('complete'));
    assert.equal(done.textContent, 'Worked for 12s');
    assert.ok(waiting.className.includes('turn-status complete'));
  } finally {
    restore();
  }
});

test('backgroundWorkCounts reads shell jobs and running agents', () => {
  assert.equal(backgroundWorkCounts({ shellJobs: { count: 0, jobs: [] } }), undefined);
  assert.deepEqual(backgroundWorkCounts({ shellJobs: { count: 2, jobs: [] } }), { shell: 2, agent: 0 });
});

test('background subscribers update independently and a later completion still reaches the mounted row', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', globals: { React } });
  const store = createSessionLaneStore();
  t.after(() => store.clear());
  let snapshot = { ...EMPTY_SNAPSHOT, sessionId: 's', items: [item], shellJobs: { count: 0, jobs: [] } };
  const publish = async (change) => {
    snapshot = { ...snapshot, ...change };
    await act(async () => {
      store.apply({ sessionId: 's', snapshot });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
  };
  function Completion() {
    const lane = useSessionLane('s', store, desktopConversationShellSnapshotsEqual);
    return React.createElement(CompletionStatus, { item: lane.items.at(-1) });
  }
  function BackgroundStatus() {
    const lane = useSessionLane('s', store, jobsSlice.equal);
    return React.createElement('output', null, `${lane.shellJobs.count}`);
  }
  await publish({});
  await act(async () =>
    root.render(
      React.createElement(React.Fragment, null, React.createElement(Completion), React.createElement(BackgroundStatus))
    )
  );
  assert.equal(document.querySelector('.turn-status').textContent, 'Worked for 12s');
  assert.equal(document.querySelector('output').textContent, '0');
  await publish({ shellJobs: { count: 2, jobs: [] }, agentJobs: [{ id: 'a' }], agentWorkers: [{ id: 'w' }] });
  assert.equal(document.querySelector('output').textContent, '2');
  assert.equal(document.querySelector('.turn-status').textContent, 'Worked for 12s');
  await publish({ items: [{ ...item, elapsedMs: 24_000 }] });
  assert.equal(document.querySelector('.turn-status').textContent, 'Worked for 24s');
  assert.equal(document.querySelector('output').textContent, '2');
  await publish({ shellJobs: { count: 0, jobs: [] }, agentJobs: [], agentWorkers: [] });
  assert.equal(document.querySelector('output').textContent, '0');
  assert.equal(document.querySelector('.turn-status').textContent, 'Worked for 24s');
});
