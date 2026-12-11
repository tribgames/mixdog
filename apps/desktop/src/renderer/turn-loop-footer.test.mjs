import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { formatElapsed } from './text-format';
import { CompletionStatus, LiveActivity } from './transcript-status';
import { TranscriptResponseFooter } from './transcript-row';
import { TurnLoopContext, turnLoopOf } from './turn-loop';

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
const reply = { kind: 'assistant', id: 'reply-1', text: 'Started the agents.', at: LOOP + 39_000 };
const report = { kind: 'tool', id: 'report-1', name: 'agent', args: { type: 'result', surface: 'agent' } };
const message = { kind: 'user', id: 'user-2', text: 'meanwhile' };
const agents = { shell: 0, agent: 2 };

function mount(t) {
  let now = NOW;
  t.mock.method(Date, 'now', () => now);
  const dom = installTestDom(t, { rootId: 'root', globals: { React } });
  const show = (items, running, ...children) =>
    act(async () =>
      dom.root.render(React.createElement(TurnLoopContext.Provider, { value: turnLoopOf(items, running) }, ...children))
    );
  return { ...dom, show, advance: (ms) => (now += ms) };
}

const statuses = (document) => [...document.querySelectorAll('.turn-status')].map((node) => node.textContent);

test('a turn ending with its agents still running waits from the loop start, ticking, with no end time', async (t) => {
  const { document, show, advance } = mount(t);
  const footer = React.createElement(TranscriptResponseFooter, {
    item: reply,
    completion: first,
    backgroundWork: agents,
  });
  await show([first], false, footer);
  assert.deepEqual(statuses(document), [`Waiting on 2 agents${formatElapsed(NOW - LOOP)}`]);
  assert.equal(document.querySelector('.response-time'), null, 'a loop still running has no end time');
  advance(5_000);
  await act(() => new Promise((resolve) => setTimeout(resolve, 1_100)));
  assert.deepEqual(statuses(document), [`Waiting on 2 agents${formatElapsed(NOW + 5_000 - LOOP)}`]);
});

test('an end stored before loops were recorded keeps today\u2019s waiting row and its end time', async (t) => {
  const { document, show } = mount(t);
  const { loopStartedAt, backgroundRemaining, ...old } = first;
  await show(
    [old],
    false,
    React.createElement(TranscriptResponseFooter, { item: reply, completion: old, backgroundWork: agents })
  );
  assert.deepEqual(statuses(document), ['Waiting on 2 agents']);
  assert.ok(document.querySelector('.response-time'));
});

test('a turn an agent report starts continues the loop\u2019s count, and the turn before claims no finish', async (t) => {
  const { document, show } = mount(t);
  const snapshot = {
    sessionId: 's',
    busy: true,
    spinner: { active: true, mode: 'responding', startedAt: NOW - 5_000 },
  };
  await show(
    [first, report],
    true,
    React.createElement(CompletionStatus, { item: first }),
    React.createElement(LiveActivity, { snapshot, turnKey: 'turn-2' })
  );
  assert.deepEqual(statuses(document), []);
  assert.ok(
    document.querySelector('.live-activity-meta').textContent.startsWith(formatElapsed(NOW - LOOP)),
    document.querySelector('.live-activity-meta').textContent
  );
});

test('a message sent while the agents run does not restart the count', async (t) => {
  const { document, show } = mount(t);
  const snapshot = {
    sessionId: 's',
    busy: true,
    spinner: { active: true, mode: 'responding', startedAt: NOW - 2_000 },
  };
  await show([first, message], true, React.createElement(LiveActivity, { snapshot, turnKey: 'turn-2' }));
  assert.ok(document.querySelector('.live-activity-meta').textContent.startsWith(formatElapsed(NOW - LOOP)));
  const second = { ...first, id: 'end-2', elapsedMs: 8_000, at: NOW - 1_000 };
  await show(
    [first, message, second],
    false,
    React.createElement(CompletionStatus, { item: first }),
    React.createElement(CompletionStatus, { item: second, backgroundWork: agents })
  );
  assert.deepEqual(statuses(document), [`Waiting on 2 agents${formatElapsed(NOW - LOOP)}`]);
});

test('the loop closes once, as the work complete in its total time', async (t) => {
  const { document, show } = mount(t);
  const last = {
    kind: 'turndone',
    id: 'end-3',
    status: 'complete',
    toolCount: 0,
    elapsedMs: 4_000,
    at: NOW - 10_000,
    loopStartedAt: LOOP,
    backgroundRemaining: false,
  };
  await show(
    [first, report, last],
    false,
    React.createElement(CompletionStatus, { item: first }),
    React.createElement(CompletionStatus, { item: last })
  );
  assert.deepEqual(statuses(document), [`Work complete in ${formatElapsed(last.at - LOOP)}`]);
});
