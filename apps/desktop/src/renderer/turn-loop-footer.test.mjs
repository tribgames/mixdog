import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { formatElapsed } from './text-format';
import { CompletionStatus, LiveActivity } from './transcript-status';
import { TranscriptResponseFooter } from './transcript-row';
import { liveLoopOf, TurnLoopContext, turnLoopOf } from './turn-loop';

const NOW = 1_800_000_000_000;
const LOOP = NOW - 300_000;
/** The loop's first turn: it started agents, which still ran as it ended. */
const first = {
  kind: 'turndone',
  id: 'end-1',
  status: 'complete',
  toolCount: 3,
  elapsedMs: 40_000,
  at: LOOP + 40_000,
  loopStartedAt: LOOP,
  backgroundRemaining: true,
};
/** A later turn of the loop that closed it: it ran no tool for four seconds. */
const last = {
  kind: 'turndone',
  id: 'end-3',
  status: 'complete',
  toolCount: 0,
  elapsedMs: 4_000,
  at: NOW - 10_000,
  loopStartedAt: LOOP,
  backgroundRemaining: false,
  loopSettledAt: NOW - 10_000,
};
const reply = { kind: 'assistant', id: 'reply-1', text: 'Started the agents.', at: LOOP + 39_000 };
const report = { kind: 'tool', id: 'report-1', name: 'agent', args: { type: 'result', surface: 'agent' } };
const message = { kind: 'user', id: 'user-2', text: 'meanwhile' };
/** The core's runtime `turnLoop` while two agents of the loop run. */
const agentsRunning = { startedAt: LOOP, turnId: 't1', running: 2, queued: 0, shells: 0, reports: 0 };
/** The core's runtime `turnLoop` once the agents finished and their report is on its way. */
const reportOnItsWay = { startedAt: LOOP, turnId: 't1', running: 0, queued: 0, shells: 0, reports: 1 };

function mount(t) {
  let now = NOW;
  t.mock.method(Date, 'now', () => now);
  const dom = installTestDom(t, { rootId: 'root', globals: { React } });
  /** `snapshot`: the core's live fields; `running`: a turn runs. */
  const show = (items, { snapshot = {}, running = false } = {}, ...children) =>
    act(async () =>
      dom.root.render(
        React.createElement(
          TurnLoopContext.Provider,
          { value: turnLoopOf(items, liveLoopOf(snapshot, running)) },
          ...children
        )
      )
    );
  return { ...dom, show, advance: (ms) => (now += ms) };
}

const statuses = (document) => [...document.querySelectorAll('.turn-status')].map((node) => node.textContent);
const runningSpinner = (startedAt, loopStartedAt) => ({
  sessionId: 's',
  busy: true,
  spinner: { active: true, mode: 'responding', startedAt, ...(loopStartedAt ? { loopStartedAt } : {}) },
});

test('a turn ending with its agents still running waits on the core’s count from the loop start, ticking, with no end time', async (t) => {
  const { document, show, advance } = mount(t);
  const footer = React.createElement(TranscriptResponseFooter, { item: reply, completion: first });
  await show([first], { snapshot: { turnLoop: agentsRunning } }, footer);
  assert.deepEqual(statuses(document), [`Waiting on 2 agents${formatElapsed(NOW - LOOP)}`]);
  assert.equal(document.querySelector('.response-time'), null, 'a loop still running has no end time');
  advance(5_000);
  await act(() => new Promise((resolve) => setTimeout(resolve, 1_100)));
  assert.deepEqual(statuses(document), [`Waiting on 2 agents${formatElapsed(NOW + 5_000 - LOOP)}`]);
});

test('an end stored before loops were recorded keeps today’s waiting row and its end time', async (t) => {
  const { document, show } = mount(t);
  const { loopStartedAt, backgroundRemaining, ...old } = first;
  await show(
    [old],
    {},
    React.createElement(TranscriptResponseFooter, {
      item: reply,
      completion: old,
      backgroundWork: { shell: 0, agent: 2 },
    })
  );
  assert.deepEqual(statuses(document), ['Waiting on 2 agents']);
  assert.ok(document.querySelector('.response-time'));
});

test('the loop closes once, as the work complete in its total time', async (t) => {
  const { document, show } = mount(t);
  await show(
    [first, report, last],
    {},
    React.createElement(CompletionStatus, { item: first }),
    React.createElement(CompletionStatus, { item: last })
  );
  assert.deepEqual(statuses(document), [`Work complete in ${formatElapsed(last.at - LOOP)}`]);
});

test('a loop whose first turn is not among the rows held still closes in its total time', async (t) => {
  const { document, show } = mount(t);
  await show([report, last], {}, React.createElement(CompletionStatus, { item: last }));
  assert.deepEqual(statuses(document), [`Work complete in ${formatElapsed(last.at - LOOP)}`]);
});

test('a session opened cold mid-loop counts the running turn from the loop’s start the core published', async (t) => {
  const { document, show } = mount(t);
  const snapshot = runningSpinner(NOW - 5_000, LOOP);
  // Cold: only the running turn's rows are held, no end of the loop among them.
  await show([report], { snapshot, running: true }, React.createElement(LiveActivity, { snapshot, turnKey: 'turn-2' }));
  const meta = document.querySelector('.live-activity-meta').textContent;
  assert.ok(meta.startsWith(formatElapsed(NOW - LOOP)), meta);
});

test('a session opened cold mid-loop waits on the agents the core counts, before the agent list is read', async (t) => {
  const { document, show } = mount(t);
  await show(
    [first],
    { snapshot: { turnLoop: agentsRunning } },
    React.createElement(CompletionStatus, { item: first })
  );
  assert.deepEqual(statuses(document), [`Waiting on 2 agents${formatElapsed(NOW - LOOP)}`]);
});

test('a loop that continues after an agent report claims no finish while the report is on its way, nor once its turn runs', async (t) => {
  const { document, show } = mount(t);
  await show(
    [first],
    { snapshot: { turnLoop: reportOnItsWay } },
    React.createElement(CompletionStatus, { item: first })
  );
  assert.deepEqual(statuses(document), [], 'the report’s turn follows: the first end finished nothing');
  const snapshot = { ...runningSpinner(NOW - 5_000, LOOP), turnLoop: reportOnItsWay };
  await show(
    [first, report],
    { snapshot, running: true },
    React.createElement(CompletionStatus, { item: first }),
    React.createElement(LiveActivity, { snapshot, turnKey: 'turn-2' })
  );
  assert.deepEqual(statuses(document), []);
  const meta = document.querySelector('.live-activity-meta').textContent;
  assert.ok(meta.startsWith(formatElapsed(NOW - LOOP)), meta);
});

test('a message sent while the agents run does not restart the count', async (t) => {
  const { document, show } = mount(t);
  const snapshot = { ...runningSpinner(NOW - 2_000, LOOP), turnLoop: agentsRunning };
  await show(
    [first, message],
    { snapshot, running: true },
    React.createElement(LiveActivity, { snapshot, turnKey: 'turn-2' })
  );
  assert.ok(document.querySelector('.live-activity-meta').textContent.startsWith(formatElapsed(NOW - LOOP)));
  const second = { ...first, id: 'end-2', elapsedMs: 8_000, at: NOW - 1_000 };
  await show(
    [first, message, second],
    { snapshot: { turnLoop: agentsRunning } },
    React.createElement(CompletionStatus, { item: first }),
    React.createElement(CompletionStatus, { item: second })
  );
  assert.deepEqual(statuses(document), [`Waiting on 2 agents${formatElapsed(NOW - LOOP)}`]);
});

test('a loop that closed between turns ends its last turn’s footer at the loop’s settlement', async (t) => {
  const { document, show } = mount(t);
  const settledAt = LOOP + 200_000;
  const done = { kind: 'loopdone', id: 'done-1', loopStartedAt: LOOP, loopSettledAt: settledAt };
  await show(
    [first, done],
    {},
    React.createElement(TranscriptResponseFooter, { item: reply, completion: first, backgroundWork: undefined })
  );
  assert.deepEqual(statuses(document), [`Work complete in ${formatElapsed(settledAt - LOOP)}`]);
  assert.ok(document.querySelector('.response-time'), 'a closed loop shows when it ended');
});
