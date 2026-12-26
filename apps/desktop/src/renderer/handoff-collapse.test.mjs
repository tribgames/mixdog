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
const { handoffLinesAt, taskReportHidden, taskWaitEndedAt, taskWaitPromptAt } = await import('./agent-chat-place.ts');
const { AgentHandoffBlock, AgentTaskLine, HandoffQuestionsContext, TaskWaitStateContext } = await import(
  './agent-task-line.tsx'
);
const { publishCatalogApprovalSessions } = await import('./session-catalog-approvals.ts');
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
  const partial = paint([round('r1', send('c1', A, 's1')), round('r2', send('c2', A, 's2')), reply, report(A, 's1')]);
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

  // Cold load with two blocked reports: only the latest wait line and one HandoffQuestion render.
  const cold = [reply, blockedReport('w-cold-1', S), blockedReport('w-cold-2', S)];
  assert.equal(taskReportHidden(cold, 1), true, 'older blocked report hidden when loaded together');
  assert.equal(taskReportHidden(cold, 2), false, 'latest blocked report shown');

  // Sequential live arrival: always one wait line and one HandoffQuestion, on the episode's latest wait.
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
    assert.equal(host.querySelectorAll('.mx-handoff-line').length, 1);
    assert.equal(host.querySelectorAll('.question-card').length, 1);

    await act(async () => root.render(renderSeq([reply, w1, w2])));
    assert.equal(host.querySelectorAll('.mx-handoff-line').length, 1, 'second wait does not add a second line');
    assert.equal(host.querySelectorAll('.question-card').length, 1, 'still only one HandoffQuestion');
    assert.equal(taskReportHidden([reply, w1, w2], 1), true);
    assert.equal(taskReportHidden([reply, w1, w2], 2), false);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('paging back to the hand-off that created a visible wait keeps the visible row line and card mounted with one waiting line', async () => {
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
                {
                  value: {
                    ended: taskWaitEndedAt(transcriptRows, index),
                    prompt: taskWaitPromptAt(transcriptRows, index),
                  },
                },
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
    await act(async () => publishCatalogApprovalSessions([{ id: S, awaitingApproval: true }]));
    // 1. Initial tail page: hand-off line is not loaded yet, so w-paged-2 shows the single waiting line and card.
    await act(async () => root.render(React.createElement(Harness, { items: [tailReply(), waitItem()] })));
    const waitIndexBefore = latestRows.findIndex((row) => row._tag === 'AssistantPart' && row.item.id === 'w-paged-2');
    assert.equal(taskReportHidden(latestRows, waitIndexBefore), false, 'wait shows on tail page');
    assert.equal(host.querySelectorAll('.mx-handoff-line').length, 1, 'one waiting line on tail page');
    const lineBefore = host.querySelector('.mx-handoff-line');
    const cardBefore = host.querySelector('.question-card');
    const inputBefore = host.querySelector('.question-other input');
    assert.equal(lineBefore.dataset.state, 'approval');
    assert.equal(host.querySelectorAll('.question-card').length, 1);
    const setValue = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    await act(async () => {
      setValue.call(inputBefore, 'draft reply');
      inputBefore.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
    assert.equal(inputBefore.value, 'draft reply');

    // 2. Older page loads as a fresh snapshot prepending the hand-off that created the wait.
    await act(async () =>
      root.render(
        React.createElement(Harness, {
          items: [handoffCall(), olderReply(), olderWaitItem(), tailReply(), waitItem()],
        })
      )
    );
    const waitIndexAfter = latestRows.findIndex((row) => row._tag === 'AssistantPart' && row.item.id === 'w-paged-2');
    const olderWaitIndex = latestRows.findIndex((row) => row._tag === 'AssistantPart' && row.item.id === 'w-paged-1');
    const olderReplyIndex = latestRows.findIndex((row) => row._tag === 'AssistantPart' && row.item.id === 'a-old');
    assert.equal(taskReportHidden(latestRows, waitIndexAfter), false, 'visible wait keeps its row across page load');
    assert.equal(taskReportHidden(latestRows, olderWaitIndex), true, 'older blocked report stays hidden');
    assert.deepEqual(handoffLinesAt(latestRows, olderReplyIndex), [], 'loaded hand-off does not draw a second line');
    assert.equal(host.querySelectorAll('.mx-handoff-line').length, 1, 'paging back never duplicates the waiting line');
    assert.equal(host.querySelector('.mx-handoff-line'), lineBefore, 'waiting line stays mounted on the visible row');
    assert.equal(host.querySelector('.mx-handoff-line').dataset.state, 'approval');
    assert.equal(host.querySelectorAll('.question-card').length, 1, 'still one HandoffQuestion');
    assert.equal(host.querySelector('.question-card'), cardBefore, 'question card does not move or remount');
    assert.equal(host.querySelector('.question-other input'), inputBefore, 'draft input node is preserved');
    assert.equal(inputBefore.value, 'draft reply', 'typed draft survives older page load');
  } finally {
    await act(async () => publishCatalogApprovalSessions([]));
    await act(async () => root.unmount());
    host.remove();
  }
});

test('after a standalone wait ends, a fresh blocked report for the same session renders a new active waiting line', async () => {
  const S = 'sess_wait_fresh_episode';
  const pending1 = {
    id: 'q-ep-1',
    name: 'ask_user',
    kind: 'question',
    args: { questions: [{ question: 'First?', options: [{ label: 'Yes' }] }] },
    sessionId: S,
  };
  const pending2 = {
    id: 'q-ep-2',
    name: 'ask_user',
    kind: 'question',
    args: { questions: [{ question: 'Second?', options: [{ label: 'Yes' }] }] },
    sessionId: S,
  };
  const intro = { kind: 'assistant', id: 'a-ep', text: 'Tracking', at: DAY + 5 };
  const wait1 = {
    kind: 'notice',
    id: 'w-ep-1',
    routine: { kind: 'task', sessionId: S, name: 'Repeat task', status: 'blocked', summary: '' },
    at: DAY + 10,
  };
  const done1 = {
    kind: 'notice',
    id: 'd-ep-1',
    routine: { kind: 'task', sessionId: S, name: 'Repeat task', status: 'completed', summary: 'Finished' },
    at: DAY + 20,
  };
  const wait2 = {
    kind: 'notice',
    id: 'w-ep-2',
    routine: { kind: 'task', sessionId: S, name: 'Repeat task', status: 'blocked', summary: '' },
    at: DAY + 30,
  };

  let latestRows = [];
  function Harness({ items, questions }) {
    const { transcriptRows } = useTranscriptRows({
      identity: 'sess_fresh_wait_test',
      sessionKey: 'sess_fresh_wait_test',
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
      { value: { chatSessionId: 'sess_fresh_wait_test', questions, agentMode: true } },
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
                {
                  value: {
                    ended: taskWaitEndedAt(transcriptRows, index),
                    prompt: taskWaitPromptAt(transcriptRows, index),
                  },
                },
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
    // 1. First wait is active.
    await act(async () => publishCatalogApprovalSessions([{ id: S, awaitingApproval: true }]));
    await act(async () => root.render(React.createElement(Harness, { items: [intro, wait1], questions: [pending1] })));
    assert.equal(host.querySelectorAll('.mx-handoff-line').length, 1);
    assert.equal(host.querySelector('.mx-handoff-line').dataset.state, 'approval');
    assert.equal(host.querySelectorAll('.question-card').length, 1);

    // 2. First wait ends: old line updates in place to Completed.
    await act(async () => publishCatalogApprovalSessions([]));
    await act(async () => root.render(React.createElement(Harness, { items: [intro, wait1, done1], questions: [] })));
    assert.equal(host.querySelectorAll('.mx-handoff-line').length, 1);
    assert.equal(host.querySelector('.mx-handoff-line').dataset.state, 'completed');
    assert.match(host.querySelector('.mx-handoff-line').textContent, /Completed/);

    // 3. A fresh blocked report arrives for the same session: old line stays Completed and the new wait renders its own active line + card.
    await act(async () => publishCatalogApprovalSessions([{ id: S, awaitingApproval: true }]));
    await act(async () =>
      root.render(React.createElement(Harness, { items: [intro, wait1, done1, wait2], questions: [pending2] }))
    );
    const wait1Index = latestRows.findIndex((row) => row._tag === 'AssistantPart' && row.item.id === 'w-ep-1');
    const wait2Index = latestRows.findIndex((row) => row._tag === 'AssistantPart' && row.item.id === 'w-ep-2');
    assert.equal(taskReportHidden(latestRows, wait1Index), false);
    assert.equal(
      taskReportHidden(latestRows, wait2Index),
      false,
      'fresh blocked report is not suppressed by the ended wait'
    );
    const lines = [...host.querySelectorAll('.mx-handoff-line')];
    assert.deepEqual(
      lines.map((line) => line.dataset.state),
      ['completed', 'approval'],
      'earlier wait stays Completed and fresh wait renders the active waiting line'
    );
    assert.equal(host.querySelectorAll('.question-card').length, 1, 'question card moves to the fresh wait');
    assert.match(host.querySelector('.question-card').textContent, /Second\?/);
  } finally {
    await act(async () => publishCatalogApprovalSessions([]));
    await act(async () => root.unmount());
    host.remove();
  }
});

test('a task report going from its waiting line to its card eases between them in one height seat', async (t) => {
  // No frame of the ease runs: a busy machine would paint some before the start height is read.
  t.mock.method(window, 'requestAnimationFrame', () => 1);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  // jsdom lays nothing out: each box is as tall as the card or the line it holds, or as its own held height.
  const own = window.HTMLElement.prototype.getBoundingClientRect;
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    const has = (selector) => this.matches(selector) || this.querySelector(selector) !== null;
    const height = this.style.height
      ? Number.parseFloat(this.style.height)
      : has('.mx-task-card')
        ? 60
        : has('.mx-handoff-line')
          ? 24
          : 0;
    return { x: 0, y: 0, top: 0, left: 0, width: 300, right: 300, height, bottom: height, toJSON() {} };
  };
  const line = (status) =>
    React.createElement(AgentTaskLine, {
      routine: { kind: 'task', sessionId: 'sess_task_swap', name: 'Swap task', status, summary: '' },
    });
  try {
    await act(async () => root.render(line('blocked')));
    const seat = host.querySelector('[data-height-seat]');
    assert.ok(seat?.querySelector('.mx-handoff-line'), 'the waiting line stands in a height seat');
    await act(async () => root.render(line('completed')));
    assert.equal(host.querySelector('[data-height-seat]'), seat, 'the card takes the same seat');
    assert.ok(seat.querySelector('.mx-task-card'), 'the card replaced the waiting line');
    assert.equal(seat.getAttribute('data-disclosure-animating'), 'true', 'the seat eases to the card');
    assert.equal(seat.style.height, '24px', 'from the height the waiting line painted');
  } finally {
    window.HTMLElement.prototype.getBoundingClientRect = own;
    await act(async () => root.unmount());
    host.remove();
  }
});
