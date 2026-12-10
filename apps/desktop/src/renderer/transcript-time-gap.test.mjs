// The coding transcript marks where the conversation paused: the time stands above a prompt sent more than an hour after
// the shown item before it ended, and above a reply more than ten minutes after. Rows go through the pane's row renderer.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver'],
  globals: {
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  },
});
test.after(() => restore());

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { projectSettledTranscriptRows } = await import('./transcript-rows.ts');
const { timeGapLabel } = await import('./transcript-time-gap.tsx');
const { setTimeFormat } = await import('./time-format-preference.ts');
const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const T0 = new Date(2026, 11, 10, 9, 0).getTime();
const iso = (at) => new Date(at).toISOString();

function project(items) {
  let turn = '';
  const turnKeys = items.map((item) => {
    if (item.kind === 'user') turn = `turn:${item.id}`;
    return turn;
  });
  return [...projectSettledTranscriptRows({ sessionKey: 's', items, turnKeys, failedTurns: new Set() }).rows];
}

const exchange = (prompt, reply, extra = {}) => [
  { kind: 'user', id: 'u1', text: 'Fix the chart colours', at: prompt, ...extra },
  { kind: 'assistant', id: 'a1', text: 'Done.', at: reply, ...extra },
  { kind: 'turndone', id: 'd1', status: 'complete', at: reply, ...extra },
];
const prompt = (id, at, extra = {}) => ({ kind: 'user', id, text: `Prompt ${id}`, at, ...extra });

function Rows({ rows, historyStart }) {
  const { renderTranscriptRow } = useConversationRowRenderer({
    snapshot: { sessionId: 's' },
    disclosureScope: 's',
    readOnly: false,
    transitioning: false,
    renderAssistantRow: undefined,
    onOpenSettings() {},
    settledItems: [],
    settledTurnKeys: [],
    optimisticActivityStartedAt: 0,
    submit: async () => true,
    questionCard: null,
    historyStart,
  });
  return rows.map((row, index) =>
    React.createElement('div', { key: row.key, 'data-row': row.key }, renderTranscriptRow(row, index, rows))
  );
}

/** A pane's rows, shown again as they change; the time above a message is read from what it paints. */
async function mountRows(t) {
  window.mixdogDesktop = {};
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const time = (id) => host.querySelector(`[data-row="s:${id}"] .transcript-time-gap time`);
  return {
    show: (rows, { historyStart = false } = {}) =>
      act(async () => root.render(React.createElement(Rows, { rows, historyStart }))),
    stampAbove: (id) => time(id)?.getAttribute('datetime') ?? null,
    label: (id) => time(id)?.textContent.replace(/\s/g, ' ') ?? null,
    painted: (id) => Boolean(host.querySelector(`[data-row="s:${id}"] article.message`)),
  };
}

test('a prompt needs strictly more than an hour of pause, a reply strictly more than ten minutes', async (t) => {
  for (const [pause, shown] of [
    [HOUR, false],
    [HOUR + 1, true],
  ]) {
    const view = await mountRows(t);
    const at = T0 + MINUTE + pause;
    await view.show(project([...exchange(T0, T0 + MINUTE), prompt('u2', at)]));
    assert.ok(view.painted('u2'));
    assert.equal(view.stampAbove('u2'), shown ? iso(at) : null, `prompt after ${pause}ms`);
  }
  for (const [pause, shown] of [
    [10 * MINUTE, false],
    [10 * MINUTE + 1, true],
  ]) {
    const view = await mountRows(t);
    await view.show(project(exchange(T0, T0 + pause)));
    assert.equal(view.stampAbove('a1'), shown ? iso(T0 + pause) : null, `reply after ${pause}ms`);
  }
});

test('a reply measures its pause from when the tool round before it ended, a live round’s too', async (t) => {
  const reply = { kind: 'assistant', id: 'a1', text: 'Built.', at: T0 + 15 * MINUTE };
  // A restored call: started at its message's time, finished 14 minutes later.
  const restored = {
    kind: 'tool',
    id: 't1',
    name: 'shell',
    args: { command: 'npm run build' },
    status: 'done',
    result: 'ok',
    at: T0,
    startedAt: T0,
    completedAt: T0 + 14 * MINUTE,
  };
  // A live turn's finished round: its run's start and completion, no message time.
  const live = {
    kind: 'tool',
    id: 't2',
    name: '__aggregate__',
    aggregate: true,
    args: { categoryOrder: ['shell'] },
    categories: { shell: 1 },
    doneCategories: { shell: 1 },
    completedCount: 1,
    result: 'ok',
    deferredDisplayReady: true,
    startedAt: T0,
    completedAt: T0 + 14 * MINUTE,
  };
  for (const round of [restored, live]) {
    const view = await mountRows(t);
    await view.show(project([prompt('u1', T0 - MINUTE), round, reply]));
    assert.ok(view.painted('a1'));
    assert.equal(view.stampAbove('a1'), null, `${round.name}: the answer came a minute after the build ended`);
  }
});

test('the item before is the last one shown, with its end: a failure and a turn’s end count, a hidden report does not', async (t) => {
  // A 65-minute run ends in a failure the user sees; the retry right after it is no pause.
  const failure = { kind: 'error', id: 'e1', text: 'Request failed', at: T0 + 65 * MINUTE };
  const failed = await mountRows(t);
  await failed.show([
    ...project([prompt('u1', T0)]),
    { _tag: 'Error', key: 's:e1', turnKey: 'turn:u1', item: failure, failures: [{ turnKey: 'turn:u1', item: failure }] },
    { _tag: 'TurnGap', key: 's:gap:u2', turnKey: 'turn:u2' },
    ...project([prompt('u2', T0 + 66 * MINUTE)]),
  ]);
  assert.ok(failed.painted('u2'));
  assert.equal(failed.stampAbove('u2'), null, 'measured from the failure');

  // The turn ran on 69 minutes after its reply; the next prompt came a minute after that end.
  const ended = await mountRows(t);
  await ended.show(
    project([
      prompt('u1', T0),
      { kind: 'assistant', id: 'a1', text: 'Working on it.', at: T0 + MINUTE },
      { kind: 'turndone', id: 'd1', status: 'complete', at: T0 + 70 * MINUTE },
      prompt('u2', T0 + 71 * MINUTE),
    ])
  );
  assert.equal(ended.stampAbove('u2'), null, 'measured from the turn’s end');

  // A child task's progress report paints nothing in the coding transcript: the pause runs from the reply above it.
  const report = {
    _tag: 'AssistantPart',
    key: 's:p1',
    turnKey: 'turn:u1',
    item: {
      kind: 'notice',
      id: 'p1',
      routine: { kind: 'task', sessionId: 'sess_child', status: 'working', summary: '' },
      at: T0 + 50 * MINUTE,
    },
  };
  const hidden = await mountRows(t);
  const settled = project(exchange(T0, T0 + MINUTE));
  await hidden.show([...settled, report, ...project([prompt('u2', T0 + 70 * MINUTE)])]);
  assert.equal(hidden.stampAbove('u2'), iso(T0 + 70 * MINUTE));
});

test('a message sent mid-turn more than an hour after the last finished item has its time above it', async (t) => {
  const sent = T0 + MINUTE + HOUR + 1;
  const waiting = {
    _tag: 'UserMessage',
    key: 's:q1',
    turnKey: 'turn:u1',
    attachedUser: false,
    item: {
      kind: 'user',
      id: 'q1',
      text: 'Still there?',
      pending: true,
      accepted: true,
      queuedBehindTurn: true,
      steer: 'pending',
      submittedAt: sent,
      at: sent,
    },
  };
  const view = await mountRows(t);
  await view.show([...project(exchange(T0, T0 + MINUTE).slice(0, 2)), waiting]);
  assert.ok(view.painted('q1'));
  assert.equal(view.stampAbove('q1'), iso(sent));
});

test('a stored reply with no time of its own is not dated by the moment it is opened', async (t) => {
  const then = Date.now() - 26 * HOUR;
  const view = await mountRows(t);
  await view.show(project([prompt('u1', then), { kind: 'assistant', id: 'a1', text: 'Partial answer' }]), {
    historyStart: true,
  });
  assert.ok(view.painted('a1'));
  assert.equal(view.stampAbove('a1'), null);
});

test('a round of parallel calls ended when its last call finished, whichever is listed last', async (t) => {
  const call = (id, completedAt) => ({
    kind: 'tool',
    id,
    name: 'shell',
    args: { command: 'npm run build' },
    result: 'ok',
    count: 1,
    completedCount: 1,
    headerFinalized: true,
    startedAt: T0,
    completedAt,
  });
  const round = {
    kind: 'tool',
    id: 't1',
    name: '__aggregate__',
    aggregate: true,
    args: { categoryOrder: ['shell'] },
    categories: { shell: 2 },
    doneCategories: { shell: 2 },
    count: 2,
    completedCount: 2,
    result: 'ok',
    deferredDisplayReady: true,
    startedAt: T0,
    // The call listed last finished first.
    completedAt: T0 + MINUTE,
    toolMembers: [call('c1', T0 + 14 * MINUTE), call('c2', T0 + MINUTE)],
  };
  const view = await mountRows(t);
  await view.show(
    project([prompt('u1', T0 - MINUTE), round, { kind: 'assistant', id: 'a1', text: 'Built.', at: T0 + 15 * MINUTE }])
  );
  assert.ok(view.painted('a1'));
  assert.equal(view.stampAbove('a1'), null);
});

test('a message waiting behind a call still out has no time above it, nor once delivered or reopened', async (t) => {
  // The turn has run two hours on one call when the message is sent.
  const running = {
    kind: 'tool',
    id: 't1',
    name: 'shell',
    args: { command: 'npm run soak' },
    at: T0 + 2 * MINUTE,
    startedAt: T0 + 2 * MINUTE,
  };
  const sent = T0 + 2 * HOUR;
  const before = project([...exchange(T0, T0 + MINUTE).slice(0, 2), running]);
  const waiting = {
    _tag: 'UserMessage',
    key: 's:q1',
    turnKey: 'turn:u1',
    attachedUser: false,
    item: {
      kind: 'user',
      id: 'q1',
      text: 'Also check the legend',
      pending: true,
      accepted: true,
      queuedBehindTurn: true,
      steer: 'pending',
      submittedAt: sent,
      at: sent,
    },
  };
  const view = await mountRows(t);
  await view.show([...before, waiting]);
  assert.ok(view.painted('q1'));
  assert.equal(view.stampAbove('q1'), null, 'waiting');
  const done = { ...running, status: 'done', result: 'ok', completedAt: sent + 5 * MINUTE };
  const delivered = project([
    ...exchange(T0, T0 + MINUTE).slice(0, 2),
    done,
    { kind: 'user', id: 'q1', text: 'Also check the legend', steered: true, at: sent + 5 * MINUTE },
  ]);
  await view.show(delivered);
  assert.equal(view.stampAbove('q1'), null, 'delivered');
  const reopened = await mountRows(t);
  await reopened.show(delivered, { historyStart: true });
  assert.equal(reopened.stampAbove('q1'), null, 'reopened');
});

test('a reply’s time is decided when its row first appears and stays when the core stamps it', async (t) => {
  for (const [ranFor, shown] of [
    [9 * MINUTE, false],
    [11 * MINUTE, true],
  ]) {
    const now = Date.now();
    const settled = project([prompt('u1', now - ranFor - MINUTE)]);
    const round = {
      _tag: 'ToolActivity',
      key: 's:t1:tool-activity',
      turnKey: 'turn:u1',
      items: [
        {
          kind: 'tool',
          id: 't1',
          name: 'shell',
          args: { command: 'ls' },
          status: 'done',
          result: 'ok',
          startedAt: now - ranFor - MINUTE,
          completedAt: now - ranFor,
        },
      ],
    };
    const live = (item) => ({ _tag: 'AssistantPart', key: 's:a1', turnKey: 'turn:u1', item, live: true });
    const view = await mountRows(t);
    await view.show([...settled, round, live({ kind: 'assistant', id: 'a1', text: 'Partial', streaming: true })]);
    assert.ok(view.painted('a1'));
    const first = view.stampAbove('a1');
    assert.equal(first !== null, shown, `${ranFor}ms after the round: decided as it appears`);
    // Stamped two minutes later, past (or still short of) ten minutes after the round: the line stays as drawn.
    const stamped = { kind: 'assistant', id: 'a1', text: 'Partial answer.', at: now + 2 * MINUTE };
    await view.show([...settled, round, { _tag: 'AssistantPart', key: 's:a1', turnKey: 'turn:u1', item: stamped }]);
    assert.equal(view.stampAbove('a1'), first, `${ranFor}ms: unchanged once stamped`);
  }
});

test('the top of a loaded page is not the start of the conversation; its genuine first message is', async (t) => {
  const page = [prompt('u5', T0 + 3 * HOUR), { kind: 'assistant', id: 'a5', text: 'Sure.', at: T0 + 3 * HOUR + MINUTE }];
  const view = await mountRows(t);
  await view.show(project(page));
  assert.ok(view.painted('u5'));
  assert.equal(view.stampAbove('u5'), null, 'older history not loaded yet');
  await view.show(project([...exchange(T0, T0 + MINUTE), ...page]));
  assert.equal(view.stampAbove('u5'), iso(T0 + 3 * HOUR), 'measured once the item before it is loaded');

  const old = Date.now() - 2 * HOUR;
  const first = await mountRows(t);
  await first.show(project(exchange(old, old + MINUTE)), { historyStart: true });
  assert.equal(first.stampAbove('u1'), iso(old), 'the conversation’s first message, against now');
});

test('“Today” becomes “Yesterday” at the next local midnight in an open transcript', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: new Date(2026, 11, 10, 23, 59, 30).getTime() });
  const at = new Date(2026, 11, 10, 23, 0).getTime();
  const view = await mountRows(t);
  await view.show(project([...exchange(at - 3 * HOUR, at - 3 * HOUR + MINUTE), prompt('u2', at)]));
  assert.equal(view.label('u2'), 'Today 11:00 PM');
  await act(async () => t.mock.timers.tick(30 * 1000));
  assert.equal(view.label('u2'), 'Yesterday 11:00 PM');
});

test('the time reads as the day and the clock in the local time zone and the chosen clock style', () => {
  const now = new Date(2026, 11, 10, 15, 50).getTime();
  const label = (...date) => {
    const { day, clock } = timeGapLabel(new Date(...date).getTime(), now);
    return `${day} ${clock}`.replace(/\s/g, ' ');
  };
  assert.equal(label(2026, 11, 10, 15, 42), 'Today 3:42 PM');
  assert.equal(label(2026, 11, 9, 21, 15), 'Yesterday 9:15 PM');
  assert.equal(label(2026, 11, 4, 10, 5), 'Friday 10:05 AM');
  assert.equal(label(2026, 11, 3, 14, 8), 'Thursday, December 3 2:08 PM');
  assert.equal(label(2025, 11, 3, 14, 8), 'Wednesday, December 3, 2025 2:08 PM');
  setTimeFormat('24h');
  try {
    assert.equal(label(2026, 11, 10, 15, 42), 'Today 15:42');
  } finally {
    setTimeFormat('system');
  }
});
