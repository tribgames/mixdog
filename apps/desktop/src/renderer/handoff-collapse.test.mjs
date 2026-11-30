// Hand-offs to one target collapse into one counted line; an ended one and
// sends to other sessions do not join it.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver'],
  globals: {
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  },
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLElement.prototype.scrollIntoView = () => {};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { handoffLinesAt, taskReportHidden, taskWaitPromptAt } = await import('./agent-chat-place.ts');
const { AgentHandoffBlock, AgentTaskLine, HandoffQuestionsContext, TaskWaitStateContext } = await import(
  './agent-task-line.tsx'
);
const { useTranscriptRows } = await import('./use-conversation-rows.ts');

const DAY = new Date(2026, 9, 27, 10, 10).getTime();
const A = 'sess_daemon_a';
const B = 'sess_daemon_b';
const send = (id, sessionId, sendId) => ({
  kind: 'tool',
  id,
  name: 'session',
  args: { action: 'send', session_id: sessionId, prompt: id },
  result: JSON.stringify({ sessionId, accepted: true, sendId, reportsBack: true }),
  status: 'done',
  startedAt: DAY,
});
const round = (key, ...items) => ({ _tag: 'ToolActivity', key, turnKey: 't1', items });
const reply = {
  _tag: 'AssistantPart',
  key: 'a1',
  turnKey: 't1',
  item: { kind: 'assistant', id: 'a1', text: 'Sent', at: DAY },
};
const report = (sessionId, sendId) => ({
  _tag: 'AssistantPart',
  key: `r-${sendId}`,
  turnKey: 't2',
  item: { kind: 'notice', id: `r-${sendId}`, routine: { kind: 'task', sessionId, status: 'completed', sendId } },
});

function paint(rows) {
  const handoffs = handoffLinesAt(rows, rows.indexOf(reply));
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  act(() => root.render(React.createElement(AgentHandoffBlock, { handoffs })));
  const lines = [...host.querySelectorAll('.mx-handoff-line')].map((line) => line.textContent);
  act(() => root.unmount());
  host.remove();
  return { lines, handoffs };
}

test('two working sends to one session paint one line with a count', () => {
  const { lines, handoffs } = paint([round('r1', send('c1', A, 's1')), round('r2', send('c2', A, 's2')), reply]);
  assert.equal(handoffs.length, 2, 'both hand-offs stay in the data');
  assert.equal(lines.length, 1);
  assert.match(lines[0], /×2/);
});

test('an ended send and a working one keep one merged working line, and ending both updates in place without dropping the line', () => {
  const partial = paint([
    round('r1', send('c1', A, 's1')),
    round('r2', send('c2', A, 's2')),
    reply,
    report(A, 's1'),
  ]);
  assert.equal(partial.handoffs.length, 2);
  assert.equal(partial.handoffs[0].ended, 'completed');
  assert.equal(partial.handoffs[1].ended, undefined);
  assert.equal(partial.lines.length, 1);
  assert.match(partial.lines[0], /×2/);
  assert.match(partial.lines[0], /Working/);

  const finished = paint([
    round('r1', send('c1', A, 's1')),
    round('r2', send('c2', A, 's2')),
    reply,
    report(A, 's1'),
    report(A, 's2'),
  ]);
  assert.equal(finished.lines.length, 1, 'line stays in place after all sends end');
  assert.match(finished.lines[0], /Completed/);
});

test('the merged line and its question card survive the first send ending', async () => {
  const pending = {
    id: 'q1',
    name: 'ask_user',
    kind: 'question',
    args: { questions: [{ question: 'Which?', options: [{ label: 'One' }] }] },
    sessionId: A,
  };
  const open = [round('r1', send('c1', A, 's1')), round('r2', send('c2', A, 's2')), reply];
  const rendered = (rows) =>
    React.createElement(
      HandoffQuestionsContext.Provider,
      { value: { chatSessionId: 'sess_home_bot', questions: [pending], agentMode: true } },
      React.createElement(AgentHandoffBlock, { handoffs: handoffLinesAt(rows, rows.indexOf(reply)) })
    );
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(rendered(open)));
  const line = host.querySelector('.mx-handoff-line');
  const input = host.querySelector('.question-other input');
  assert.match(line.textContent, /×2/);
  const setValue = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
  await act(async () => {
    setValue.call(input, 'typed answer');
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  assert.equal(input.value, 'typed answer');

  // The first send ends: same root, the group keeps its identity and stays mounted.
  await act(async () => root.render(rendered([...open, report(A, 's1')])));
  assert.equal(host.querySelectorAll('.mx-handoff-line').length, 1);
  assert.match(host.querySelector('.mx-handoff-line').textContent, /×2/);
  assert.equal(host.querySelector('.mx-handoff-line'), line, 'the line node is kept');
  assert.equal(host.querySelector('.question-other input'), input, 'the question card is kept');
  assert.equal(input.value, 'typed answer');
  await act(async () => root.unmount());
  host.remove();
});

test('sends to different sessions paint separately', () => {
  const { lines } = paint([round('r1', send('c1', A, 's1')), round('r2', send('c2', B, 's2')), reply]);
  assert.equal(lines.length, 2);
  assert.ok(lines.every((line) => !/×/.test(line)));
});

const blockedReport = (id, sessionId, name = 'Task work') => ({
  _tag: 'AssistantPart',
  key: id,
  turnKey: `t-${id}`,
  item: {
    kind: 'notice',
    id,
    routine: { kind: 'task', sessionId, name, status: 'blocked', summary: '' },
    at: DAY,
  },
});

test('without a hand-off line, only one wait and one HandoffQuestion show per session across multiple blocked reports', async () => {
  const S = 'sess_wait_multi';
  const pending = {
    id: 'q-wait-1',
    name: 'ask_user',
    kind: 'question',
    args: { questions: [{ question: 'Proceed?', options: [{ label: 'Yes' }] }] },
    sessionId: S,
  };

  // Cold load with two blocked reports: only one wait line and one HandoffQuestion render.
  const cold = [reply, blockedReport('w-cold-1', S), blockedReport('w-cold-2', S)];
  assert.equal(taskReportHidden(cold, 1), true, 'older blocked report hidden when loaded together');
  assert.equal(taskReportHidden(cold, 2), false, 'latest blocked report shown');

  // Sequential live arrival: first wait stays visible, second stays hidden, always 1 HandoffQuestion.
  const S2 = 'sess_wait_seq';
  const pending2 = { ...pending, id: 'q-wait-2', sessionId: S2 };
  const w1 = blockedReport('w-seq-1', S2);
  const w2 = blockedReport('w-seq-2', S2);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const renderSeq = (rows) =>
    React.createElement(
      HandoffQuestionsContext.Provider,
      { value: { chatSessionId: 'sess_home_bot', questions: [pending2], agentMode: true } },
      rows.map((row, index) => {
        if (row._tag !== 'AssistantPart' || !row.item.routine || taskReportHidden(rows, index)) return null;
        return React.createElement(
          TaskWaitStateContext.Provider,
          { key: row.key, value: { prompt: taskWaitPromptAt(rows, index) } },
          React.createElement(AgentTaskLine, { routine: row.item.routine })
        );
      })
    );
  try {
    await act(async () => root.render(renderSeq([reply, w1])));
    const firstLine = host.querySelector('.mx-handoff-line');
    assert.equal(host.querySelectorAll('.mx-handoff-line').length, 1);
    assert.equal(host.querySelectorAll('.question-card').length, 1);

    await act(async () => root.render(renderSeq([reply, w1, w2])));
    assert.equal(host.querySelectorAll('.mx-handoff-line').length, 1, 'second wait does not add a second line');
    assert.equal(host.querySelector('.mx-handoff-line'), firstLine, 'first wait line stays mounted');
    assert.equal(host.querySelectorAll('.question-card').length, 1, 'still only one HandoffQuestion');
    assert.equal(taskReportHidden([reply, w1, w2], 1), false);
    assert.equal(taskReportHidden([reply, w1, w2], 2), true);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('loading an older page with the hand-off line never hides an already-visible wait row or duplicates HandoffQuestion', async () => {
  const S = 'sess_wait_paged';
  const pending = {
    id: 'q-paged-1',
    name: 'ask_user',
    kind: 'question',
    args: { questions: [{ question: 'Ship?', options: [{ label: 'Yes' }] }] },
    sessionId: S,
  };
  const waitItem = () => ({
    kind: 'notice',
    id: 'w-paged-2',
    routine: { kind: 'task', sessionId: S, name: 'Paged task', status: 'blocked', summary: '' },
    at: DAY + 20,
  });
  const olderWaitItem = () => ({
    kind: 'notice',
    id: 'w-paged-1',
    routine: { kind: 'task', sessionId: S, name: 'Paged task', status: 'blocked', summary: '' },
    at: DAY + 10,
  });
  const olderReply = () => ({ kind: 'assistant', id: 'a-old', text: 'Handed off', at: DAY + 5 });
  const tailReply = () => ({ kind: 'assistant', id: 'a-tail', text: 'Waiting', at: DAY + 15 });
  const handoffCall = () => send('c-old', S, 's-old');

  let latestRows = [];
  function Harness({ items }) {
    const { transcriptRows } = useTranscriptRows({
      identity: 'sess_paged_wait_test',
      sessionKey: 'sess_paged_wait_test',
      settledItems: items,
      settledRowItems: items,
      failedTurnKeys: [],
      precomputedTurnKeys: null,
      pendingItems: [],
      liveItem: null,
      busy: false,
      commandBusy: false,
      commandActivityVisible: false,
      optimisticActivityStartedAt: 0,
    });
    latestRows = transcriptRows;
    return React.createElement(
      HandoffQuestionsContext.Provider,
      { value: { chatSessionId: 'sess_paged_wait_test', questions: [pending], agentMode: true } },
      transcriptRows.map((row, index) => {
        const block = handoffLinesAt(transcriptRows, index);
        const waitHidden = taskReportHidden(transcriptRows, index);
        const routine = row._tag === 'AssistantPart' ? row.item.routine : null;
        return React.createElement(
          React.Fragment,
          { key: row.key },
          routine && !waitHidden
            ? React.createElement(
                TaskWaitStateContext.Provider,
                { value: { prompt: taskWaitPromptAt(transcriptRows, index) } },
                React.createElement(AgentTaskLine, { routine })
              )
            : null,
          block.length ? React.createElement(AgentHandoffBlock, { handoffs: block }) : null
        );
      })
    );
  }

  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    // 1. Initial tail page: hand-off line is not loaded yet, so w-paged-2 shows.
    await act(async () => root.render(React.createElement(Harness, { items: [tailReply(), waitItem()] })));
    const waitIndexBefore = latestRows.findIndex((row) => row._tag === 'AssistantPart' && row.item.id === 'w-paged-2');
    assert.equal(taskReportHidden(latestRows, waitIndexBefore), false, 'wait shows on tail page');
    assert.equal(host.querySelectorAll('.question-card').length, 1);

    // 2. Older page loads as a fresh snapshot (cloned items) prepending hand-off + earlier blocked wait.
    await act(async () =>
      root.render(
        React.createElement(Harness, {
          items: [handoffCall(), olderReply(), olderWaitItem(), tailReply(), waitItem()],
        })
      )
    );
    const waitIndexAfter = latestRows.findIndex((row) => row._tag === 'AssistantPart' && row.item.id === 'w-paged-2');
    const olderWaitIndex = latestRows.findIndex((row) => row._tag === 'AssistantPart' && row.item.id === 'w-paged-1');
    assert.equal(taskReportHidden(latestRows, waitIndexAfter), false, 'already-visible wait does not hide on page load');
    assert.equal(taskReportHidden(latestRows, olderWaitIndex), true, 'older unloaded wait stays hidden');
    assert.equal(
      host.querySelectorAll('.question-card').length,
      1,
      'older hand-off line does not render a duplicate HandoffQuestion'
    );
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
