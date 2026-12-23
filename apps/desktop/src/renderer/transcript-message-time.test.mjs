// Every message in the coding transcript shows its stored time in its own meta line (a prompt's foot line, a reply's
// footer), and a date stands above the first message of each local day. The bot chat keeps its own bubble times and day
// pills, the user's in that same foot line. Rows go through the pane's row renderer.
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
const { setTimeFormat } = await import('./time-format-preference.ts');
const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');
const { REVEAL_END_MS } = await import('./use-transcript-text-reveal.ts');
const { preloadMarkdownBody } = await import('./markdown-body-loader.ts');
await preloadMarkdownBody();

const MINUTE = 60_000;
const at = (day, hour, minute) => new Date(2026, 11, day, hour, minute).getTime();
const clock = (time, options = {}) =>
  new Intl.DateTimeFormat('en', { timeStyle: 'short', ...options }).format(time).replace(/\s/g, ' ');
const date = (time) => new Intl.DateTimeFormat('en', { dateStyle: 'full' }).format(time);

function project(items) {
  let turn = '';
  const turnKeys = items.map((item) => {
    if (item.kind === 'user') turn = `turn:${item.id}`;
    return turn;
  });
  return [...projectSettledTranscriptRows({ sessionKey: 's', items, turnKeys, failedTurns: new Set() }).rows];
}

const turn = (id, prompt, reply) => [
  { kind: 'user', id: `u${id}`, text: `Prompt ${id}`, at: prompt },
  { kind: 'assistant', id: `a${id}`, text: `Reply ${id}`, at: reply - MINUTE },
  { kind: 'turndone', id: `d${id}`, status: 'complete', at: reply },
];

function Rows({ rows, historyStart, agentMode }) {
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
    agentMode,
  });
  return rows.map((row, index) =>
    React.createElement('div', { key: row.key, 'data-row': row.key }, renderTranscriptRow(row, index, rows))
  );
}

/** A pane's rows; what each message shows is read from what it paints. */
async function mountRows(t) {
  window.mixdogDesktop = {};
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const text = (node) => node?.textContent.replace(/\s/g, ' ') ?? null;
  const within = (id, selector) => host.querySelector(`[data-row="s:${id}"] ${selector}`);
  return {
    show: (rows, { historyStart = true, agentMode = false } = {}) =>
      act(async () => root.render(React.createElement(Rows, { rows, historyStart, agentMode }))),
    sent: (id) => text(within(id, '.message.user .message-user-foot .message-time')),
    replied: (id) => text(within(id, '.response-footer .response-time')),
    dateAbove: (id) => text(within(id, '.transcript-day-divider')),
    painted: (id) => Boolean(within(id, 'article.message')),
    all: (selector) => [...host.querySelectorAll(selector)].map(text),
  };
}

test('your message shows when you sent it and the reply when its turn ended, as stored', async (t) => {
  // Opened days later: the times are the stored ones, not the moment the conversation is read.
  t.mock.timers.enable({ apis: ['Date'], now: at(20, 9, 0) });
  const view = await mountRows(t);
  await view.show(project(turn(1, at(11, 15, 42), at(11, 15, 44))));
  assert.equal(view.sent('u1'), clock(at(11, 15, 42)));
  assert.equal(view.replied('a1'), clock(at(11, 15, 44)));
});

test('the times follow the chosen clock style', async (t) => {
  t.after(() => setTimeFormat('system'));
  setTimeFormat('24h');
  const view = await mountRows(t);
  await view.show(project(turn(1, at(11, 15, 42), at(11, 15, 44))));
  assert.equal(view.sent('u1'), clock(at(11, 15, 42), { hourCycle: 'h23' }));
  assert.equal(view.replied('a1'), clock(at(11, 15, 44), { hourCycle: 'h23' }));
});

test('a date stands at the top and where the date changes, never over a pause within one day', async (t) => {
  const view = await mountRows(t);
  await view.show(
    project([
      ...turn(1, at(10, 23, 48), at(10, 23, 52)),
      ...turn(2, at(11, 0, 7), at(11, 0, 9)),
      // Four hours later the same day.
      ...turn(3, at(11, 4, 10), at(11, 4, 12)),
    ])
  );
  assert.equal(view.dateAbove('u1'), date(at(10, 23, 48)));
  assert.equal(view.dateAbove('a1'), null);
  assert.equal(view.dateAbove('u2'), date(at(11, 0, 7)));
  assert.equal(view.dateAbove('a2'), null);
  assert.equal(view.dateAbove('u3'), null);
  assert.equal(view.all('.transcript-day-divider').length, 2);
});

test('a reply finished after midnight stands under the new date, and the prompt after it is not dated again', async (t) => {
  const view = await mountRows(t);
  await view.show(
    project([
      { kind: 'user', id: 'u1', text: 'Prompt 1', at: at(10, 23, 50) },
      { kind: 'assistant', id: 'a1', text: 'Reply 1', at: at(10, 23, 59) },
      { kind: 'turndone', id: 'd1', status: 'complete', at: at(11, 0, 1) },
      { kind: 'user', id: 'u2', text: 'Prompt 2', at: at(11, 0, 5) },
    ])
  );
  assert.equal(view.replied('a1'), clock(at(11, 0, 1)));
  assert.equal(view.dateAbove('a1'), date(at(11, 0, 1)));
  assert.equal(view.dateAbove('u2'), null);
});

test('a tool round that ends after midnight does not swallow the date change before the reply', async (t) => {
  const view = await mountRows(t);
  await view.show(
    project([
      { kind: 'user', id: 'u1', text: 'Fix the build', at: at(10, 23, 50) },
      {
        kind: 'tool',
        id: 't1',
        name: 'shell',
        args: { command: 'npm run build' },
        status: 'done',
        result: 'ok',
        at: at(10, 23, 55),
        startedAt: at(10, 23, 55),
        completedAt: at(11, 0, 2),
      },
      { kind: 'assistant', id: 'a1', text: 'Built.', at: at(11, 0, 3) },
      { kind: 'turndone', id: 'd1', status: 'complete', at: at(11, 0, 3) },
    ])
  );
  assert.equal(view.replied('a1'), clock(at(11, 0, 3)));
  assert.equal(view.dateAbove('a1'), date(at(11, 0, 3)));
});

test('a reply that starts streaming before midnight and is stamped after it moves under the new date', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: at(10, 23, 59) + 30_000 });
  const prompt = { kind: 'user', id: 'u1', text: 'Prompt 1', at: at(10, 23, 58) };
  const view = await mountRows(t);
  const streaming = (text) => [
    ...project([prompt]),
    {
      _tag: 'AssistantPart',
      key: 's:a1',
      turnKey: 'turn:u1',
      item: { kind: 'assistant', id: 'a1', text, streaming: true },
      live: true,
    },
  ];
  await view.show(streaming('Partial'));
  assert.ok(view.painted('a1'));
  assert.equal(view.dateAbove('a1'), null, 'streaming on the prompt’s day');
  // Midnight passes while it still streams: no date comes in above the lines being read.
  t.mock.timers.setTime(at(11, 0, 0) + 10_000);
  await view.show(streaming('Partial ans'));
  assert.ok(view.painted('a1'));
  assert.equal(view.dateAbove('a1'), null, 'a reply not stamped yet has no day');
  await view.show(
    project([
      prompt,
      { kind: 'assistant', id: 'a1', text: 'Partial answer.', at: at(11, 0, 0) + 40_000 },
      { kind: 'turndone', id: 'd1', status: 'complete', at: at(11, 0, 1) },
    ])
  );
  // The settled reply first reveals what the stream had not shown yet (within REVEAL_END_MS), then shows its footer.
  for (let frame = 0; frame <= Math.ceil(REVEAL_END_MS / 16) && view.replied('a1') === null; frame += 1) {
    await act(() => new Promise((resolve) => requestAnimationFrame(resolve)));
  }
  assert.equal(view.replied('a1'), clock(at(11, 0, 1)));
  assert.equal(view.dateAbove('a1'), date(at(11, 0, 1)), 'filed under its settled time');
});

test('switching the clock style redraws the times already shown, in the transcript and the bot chat', async (t) => {
  t.after(() => setTimeFormat('system'));
  setTimeFormat('12h');
  const rows = project(turn(1, at(11, 15, 42), at(11, 15, 44)));
  const coding = await mountRows(t);
  await coding.show(rows);
  const chat = await mountRows(t);
  await chat.show(rows, { agentMode: true });
  assert.equal(chat.sent('u1'), clock(at(11, 15, 42), { hourCycle: 'h12' }));
  assert.equal(coding.sent('u1'), clock(at(11, 15, 42), { hourCycle: 'h12' }));
  await act(async () => setTimeFormat('24h'));
  assert.equal(coding.sent('u1'), clock(at(11, 15, 42), { hourCycle: 'h23' }));
  assert.equal(coding.replied('a1'), clock(at(11, 15, 44), { hourCycle: 'h23' }));
  assert.equal(chat.sent('u1'), clock(at(11, 15, 42), { hourCycle: 'h23' }));
});

test('the top of a loaded page is not the start of the conversation: its date waits for what lies above', async (t) => {
  const page = project(turn(5, at(11, 9, 0), at(11, 9, 2)));
  const view = await mountRows(t);
  await view.show(page, { historyStart: false });
  assert.ok(view.painted('u5'));
  assert.equal(view.dateAbove('u5'), null);
  await view.show(project([...turn(4, at(10, 18, 0), at(10, 18, 3)), ...turn(5, at(11, 9, 0), at(11, 9, 2))]), {
    historyStart: true,
  });
  assert.equal(view.dateAbove('u4'), date(at(10, 18, 0)));
  assert.equal(view.dateAbove('u5'), date(at(11, 9, 0)));
});

test('a record with no time shows none and no date; the first dated message after it opens its day', async (t) => {
  const view = await mountRows(t);
  await view.show(
    project([
      { kind: 'user', id: 'u1', text: 'Imported question' },
      { kind: 'assistant', id: 'a1', text: 'Imported answer' },
      { kind: 'turndone', id: 'd1', status: 'complete' },
      { kind: 'user', id: 'u2', text: 'Today’s question', at: at(11, 9, 12) },
    ])
  );
  assert.ok(view.painted('u1'));
  assert.equal(view.sent('u1'), null);
  assert.equal(view.replied('a1'), null);
  assert.equal(view.dateAbove('u1'), null);
  assert.equal(view.dateAbove('u2'), date(at(11, 9, 12)));
  assert.equal(view.sent('u2'), clock(at(11, 9, 12)));
});

test('a message waiting to be sent, or not sent, has no time until the model reads it', async (t) => {
  const sent = at(11, 16, 31);
  const message = (extra) => ({
    _tag: 'UserMessage',
    key: 's:q1',
    turnKey: 'turn:u1',
    attachedUser: false,
    item: { kind: 'user', id: 'q1', text: 'Commit messages in Korean.', at: sent, submittedAt: sent, ...extra },
  });
  const before = project(turn(1, at(11, 16, 20), at(11, 16, 25)));
  const view = await mountRows(t);
  for (const steer of ['pending', 'failed']) {
    await view.show([...before, message({ steer, pending: true, queuedBehindTurn: true })]);
    assert.ok(view.painted('q1'), steer);
    assert.equal(view.sent('q1'), null, steer);
  }
  await view.show([...before, message({ steered: true })]);
  assert.equal(view.sent('q1'), clock(sent));
});

test('a bot conversation keeps its bubble times and day pill, with no transcript times added', async (t) => {
  const view = await mountRows(t);
  await view.show(project(turn(1, at(11, 15, 42), at(11, 15, 43))), { agentMode: true });
  assert.ok(view.painted('u1'));
  assert.deepEqual(view.all('.response-time, .transcript-day-divider'), []);
  assert.deepEqual(view.all('.mx-chat-day'), [date(at(11, 15, 42))]);
  assert.deepEqual(view.all('.message-time'), [clock(at(11, 15, 42))]);
  assert.equal(view.sent('u1'), clock(at(11, 15, 42)));
});
