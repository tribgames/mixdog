// Agent mode (에이전트 모드): which sessions take it, the bubble runs, the
// messenger composer, the phone's no-tab chat slot — and coding mode left as it was.
import { preloadSyncMarkdownParser } from './markdown-worker-client.ts';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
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
const { roomMemberSessionId, roomSessionId } = await import(
  '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs'
);
const { AgentRoutineCard } = await import('./agent-chat-row.tsx');
const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');
const { publishAgentRooms } = await import('./agent-room-store.ts');
const { publishSessionGlances } = await import('./session-glance-store.ts');
const { publishCatalogApprovalSessions } = await import('./session-catalog-approvals.ts');
const { Composer } = await import('./Composer.tsx');
const { MENTION_SEARCH_DEBOUNCE_MS } = await import('./use-composer-palettes.ts');
const ROOM = roomSessionId('release01');
const HOME = 'sess_home_github-watcher';

const DAY1 = new Date(2026, 9, 19, 13, 36).getTime();
const user = (id, at) => ({ _tag: 'UserMessage', key: id, turnKey: id, item: { kind: 'user', id, text: id, at } });

test('routine card actions: retry delivery re-sends, run history opens the run session', async (t) => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const calls = [];
  const opened = [];
  const previous = window.mixdogDesktop;
  window.mixdogDesktop = { ...previous, invokeCapability: async (request) => calls.push(request) };
  // The card dispatches on the DOM's window: its own event class.
  const NodeCustomEvent = globalThis.CustomEvent;
  globalThis.CustomEvent = window.CustomEvent;
  t.after(() => {
    globalThis.CustomEvent = NodeCustomEvent;
  });
  const onOpen = (event) => opened.push(event.detail.sessionId);
  window.addEventListener('mixdog:open-task-session', onOpen);
  t.after(() => {
    act(() => root.unmount());
    host.remove();
    window.mixdogDesktop = previous;
    window.removeEventListener('mixdog:open-task-session', onOpen);
  });
  const item = {
    kind: 'notice',
    at: DAY1,
    text: 'x',
    routine: {
      kind: 'webhook',
      name: 'gh-pr',
      status: 'completed',
      runId: 'r1',
      runSessionId: 'sess_run_1',
      delivery: 'failed',
    },
  };
  await act(async () => root.render(React.createElement(AgentRoutineCard, { runs: [item], sessionId: HOME })));
  const button = (label) => [...host.querySelectorAll('button')].find((node) => node.textContent === label);
  await act(async () => button('Retry').click());
  assert.deepEqual(calls, [{ capability: 'retryRoutineDelivery', args: ['webhook', 'gh-pr'] }]);
  await act(async () => button('Run history').click());
  assert.deepEqual(opened, ['sess_run_1']);
});

function rowHarness(t) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return async (element) => {
    await act(async () => root.render(element));
    return host.innerHTML;
  };
}

const DEV = 'sess_dev_1';
const CLERK_HOME = 'sess_home_agent-a70d746b04';

const rowOptions = (sessionId, overrides = {}) => ({
  snapshot: { sessionId },
  disclosureScope: sessionId,
  readOnly: false,
  transitioning: false,
  renderAssistantRow: undefined,
  onOpenSettings() {},
  settledItems: [],
  settledTurnKeys: [],
  optimisticActivityStartedAt: 0,
  submit: async () => true,
  questionCard: null,
  agentMode: true,
  historyStart: true,
  ...overrides,
});

const renderRows = (render, options, rows, { wrap = (children) => children, rowAttrs = () => ({}) } = {}) => {
  function Rows() {
    const { renderTranscriptRow } = useConversationRowRenderer(options);
    return wrap(
      rows.map((row, index) =>
        React.createElement('div', { key: row.key, ...rowAttrs(row) }, renderTranscriptRow(row, index, rows))
      )
    );
  }
  return render(React.createElement(Rows));
};

function captureOpenedSessions(t) {
  const opened = [];
  const onOpen = (event) => opened.push(event.detail.sessionId);
  const NodeCustomEvent = globalThis.CustomEvent;
  globalThis.CustomEvent = window.CustomEvent;
  window.addEventListener('mixdog:open-task-session', onOpen);
  t.after(() => {
    globalThis.CustomEvent = NodeCustomEvent;
    window.removeEventListener('mixdog:open-task-session', onOpen);
  });
  return opened;
}

const dots = (html) => html.match(/class="mx-chat-dots"/g)?.length ?? 0;
test('a bot chat: the finished reply takes the typing bubble’s place, and the turn’s end moves no row', async (t) => {
  await preloadSyncMarkdownParser();
  const { sessionReducer, desktopSessionState } = await import(
    '../../../../packages/protocol-client/src/session-state.ts'
  );
  const { useStreamingTail, useTranscriptRows } = await import('./use-conversation-rows.ts');
  // The Rust core's notifications for one turn (a note, a read, a note, an edit, the reply, the turn's end), each
  // published as its own frame. The recording leaves out the runtime's busy at the turn's start; it is told here.
  const recorded = JSON.parse(
    readFileSync(new URL('../../../../packages/protocol-client/test/live-turn-items.json', import.meta.url), 'utf8')
  );
  const idle = recorded.findLast((frame) => frame.method === 'thread/runtime/updated');
  const frames = recorded.flatMap((frame) =>
    frame.method === 'turn/started'
      ? [frame, { ...idle, params: { ...idle.params, value: { ...idle.params.value, busy: true } } }]
      : [frame]
  );
  const replyAt = frames.findLastIndex(
    (frame) => frame.method === 'item/completed' && frame.params.item.type === 'agentMessage'
  );
  const busyAt = frames.findIndex((frame) => frame.method === 'thread/runtime/updated' && frame.params.value.busy);
  // The recording predates the core's mark on the turn's final assistant commit; the core's own test holds the mark,
  // and here only the final reply carries it while interim messages stay unmarked.
  frames[replyAt] = structuredClone(frames[replyAt]);
  frames[replyAt].params.item.meta.ext = { ...(frames[replyAt].params.item.meta.ext ?? {}), turnFinal: true };
  const session = 'sess_home_turn-end';
  function Chat({ snapshot }) {
    const settledItems = snapshot.items;
    const { activeStreamingTail, settledRowItems } = useStreamingTail(snapshot.streamingTail, settledItems);
    const { settledTurnKeys, transcriptRows } = useTranscriptRows({
      identity: session,
      sessionKey: session,
      settledItems,
      settledRowItems,
      failedTurnKeys: snapshot.failedTurnKeys,
      precomputedTurnKeys: snapshot.transcriptTurnKeys,
      pendingItems: [],
      liveItem: activeStreamingTail,
      busy: snapshot.busy,
      commandBusy: snapshot.commandBusy,
      commandActivityVisible: false,
      optimisticActivityStartedAt: 0,
    });
    const { renderTranscriptRow } = useConversationRowRenderer(
      rowOptions(session, { snapshot, readOnly: true, settledItems, settledTurnKeys })
    );
    return transcriptRows.map((row, index) =>
      React.createElement('div', { key: row.key, 'data-row': row.key }, renderTranscriptRow(row, index, transcriptRows))
    );
  }
  const render = rowHarness(t);
  const box = document.createElement('div');
  let fold = sessionReducer.initial({ thread: { id: session }, state: {}, items: [] });
  let before = [];
  for (const [step, frame] of frames.entries()) {
    fold = sessionReducer.apply(fold, { jsonrpc: '2.0', ...frame });
    const snapshot = { ...desktopSessionState(fold, []), sessionId: session };
    const html = await render(React.createElement(Chat, { snapshot }));
    box.innerHTML = html;
    const painted = [...box.children].filter((node) => node.innerHTML !== '').map((node) => node.dataset.row);
    // From the first busy frame to the reply, more of the turn is to come: one bubble, through each note and tool.
    if (step > busyAt && step < replyAt)
      assert.equal(
        dots(html),
        1,
        `one typing bubble at frame ${step} (${frame.method} ${frame.params.item?.type ?? ''})`
      );
    if (step === replyAt) {
      assert.match(html, /I changed hello\.txt\./);
      assert.equal(dots(html), 0, 'the reply lands in the typing bubble’s place');
    }
    // The chat follows its end: a row moves down when the bubbles painted below it become fewer (a painted bubble is
    // never shorter than the typing bubble).
    for (const key of before) {
      if (!painted.includes(key)) continue;
      const below = (rows) => rows.length - 1 - rows.indexOf(key);
      assert.ok(
        below(painted) >= below(before),
        `${key} moved down at frame ${step} (${frame.method} ${frame.params.item?.type ?? ''})`
      );
    }
    before = painted;
  }
  assert.equal(dots(box.innerHTML), 0);
  assert.match(box.innerHTML, /I changed hello\.txt\./);
});

function composerProps(calls, overrides = {}) {
  return {
    turnBusy: false,
    commandBusy: false,
    transitioning: false,
    focusRequest: 0,
    historyScope: 'agent-test',
    identityScope: 'agent-test',
    recoveryScope: 'agent-test',
    projectScope: 'C:/project',
    sessionId: ROOM,
    hasConversation: true,
    provider: 'openai-oauth',
    model: 'test-model',
    effort: 'medium',
    fast: false,
    fastCapable: true,
    paneActive: true,
    submit: async (content) => {
      calls.push(content);
      return true;
    },
    abort: async () => {},
    invokeResult: (action) => action(),
    applySnapshot() {},
    onNewTask() {},
    onResumeSession() {},
    onOpenSessions() {},
    onOpenProjects() {},
    onOpenSettings() {},
    onOpenCommandSurface() {},
    dropTargetRef: { current: null },
    ...overrides,
  };
}

async function mountComposer(t) {
  window.mixdogDesktop = {
    invokeCapability: async (request) => {
      if (request.capability === 'getVoiceStatus') return { value: { installed: false } };
      if (request.capability === 'skillsStatus') return { value: { skills: [{ name: 'deploy', state: 'inUse' }] } };
      return { value: {} };
    },
    searchProjectFiles: async () => ['src/a.ts'],
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const input = () => host.querySelector('textarea');
  const type = async (value) => {
    // The file-mention search waits MENTION_SEARCH_DEBOUNCE_MS on its own debounce timer
    // (use-composer-palettes.ts): that timer is held here and fired on demand, so the search's
    // answer is awaited through the mock rather than through elapsed time.
    const realSetTimeout = window.setTimeout;
    const realClearTimeout = window.clearTimeout;
    const held = new Map();
    let nextId = -1;
    window.setTimeout = (callback, delay, ...rest) => {
      if (delay !== MENTION_SEARCH_DEBOUNCE_MS) return realSetTimeout.call(window, callback, delay, ...rest);
      held.set(nextId, callback);
      return nextId--;
    };
    window.clearTimeout = (id) => {
      if (!held.delete(id)) realClearTimeout.call(window, id);
    };
    try {
      await act(async () => {
        const field = input();
        field.focus();
        Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(field, value);
        field.setSelectionRange(value.length, value.length);
        field.dispatchEvent(new window.Event('input', { bubbles: true }));
      });
      for (const [id, callback] of [...held]) {
        held.delete(id);
        await act(async () => callback());
      }
    } finally {
      window.setTimeout = realSetTimeout;
      window.clearTimeout = realClearTimeout;
    }
  };
  const key = async (name) => {
    await act(async () => {
      input().dispatchEvent(new window.KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true }));
      await new Promise((resolve) => window.setTimeout(resolve, 0));
    });
  };
  const render = (props) => act(async () => root.render(React.createElement(Composer, props)));
  return { host, input, type, key, render };
}

const textOf = (content) =>
  typeof content === 'string' ? content : content.find((part) => part.type === 'text')?.text;

const publishReleaseRoom = (members = ['bench', 'release']) =>
  publishAgentRooms([
    {
      id: ROOM,
      agentRoom: {
        id: 'release01',
        name: '릴리스 점검',
        members,
        memberNames: { bench: 'Bench', release: '릴리스 관리' },
        maxRounds: 1,
        maxMessages: 6,
        shareTools: false,
      },
    },
  ]);

async function mountReleaseRoomComposer(t, overrides = {}) {
  publishReleaseRoom();
  t.after(() => publishAgentRooms([]));
  const calls = [];
  const mounted = await mountComposer(t);
  await mounted.render(composerProps(calls, { agentMode: true, ...overrides }));
  return { ...mounted, calls };
}

test('the agent-mode room composer: `@` tags a member who then answers on the /ask path', async (t) => {
  const { host, type, key, calls } = await mountReleaseRoomComposer(t);
  await type('@be');
  const palette = document.getElementById('composer-room-ask-palette');
  assert.ok(palette, '@ opens the member picker');
  assert.deepEqual(
    [...palette.querySelectorAll('[role="option"]')].map((option) => option.textContent),
    ['Bench']
  );
  await act(async () => palette.querySelector('[role="option"]').click());
  assert.equal(host.querySelector('.mx-chat-tag')?.textContent, '@Bench');
  await type('서명 확인해 줘');
  await key('Enter');
  assert.equal(textOf(calls.at(-1)), '/ask bench 서명 확인해 줘', 'the tagged member answers on the /ask path');
  assert.equal(host.querySelector('.mx-chat-tag'), null);
});

test('the agent-mode composer runs /compact and /clear as commands, other `/` lines stay text', async (t) => {
  const calls = [];
  const capabilities = [];
  const clearedToNewTask = [];
  const { input, type, key, render } = await mountComposer(t);
  const base = window.mixdogDesktop.invokeCapability;
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'compact' || request.capability === 'clear') capabilities.push(request.capability);
    return base(request);
  };
  const props = (overrides = {}) =>
    composerProps(calls, {
      agentMode: true,
      sessionId: HOME,
      identityScope: HOME,
      onClearToNewTask: () => clearedToNewTask.push(HOME),
      ...overrides,
    });
  await render(props());

  await type('/compact');
  await key('Enter');
  await type('/clear');
  await key('Enter');
  assert.deepEqual(capabilities, ['compact', 'clear'], 'idle: both run as commands, in place');
  assert.deepEqual(calls, [], 'neither is sent as a message, so nothing is queued');
  assert.deepEqual(clearedToNewTask, [], '/clear keeps the persistent thread instead of opening a New Task');

  await type('/new');
  await key('Enter');
  await type('/compact now please');
  await key('Enter');
  assert.deepEqual(calls.map(textOf), ['/new'], 'other slash lines still go out as typed');
  assert.deepEqual(capabilities, ['compact', 'clear', 'compact']);

  // While a reply runs they act as in coding sessions: /compact runs, /clear waits for the turn.
  await render(props({ turnBusy: true }));
  await type('/compact');
  await key('Enter');
  await type('/clear');
  await key('Enter');
  assert.deepEqual(capabilities, ['compact', 'clear', 'compact', 'compact']);
  assert.deepEqual(calls.map(textOf), ['/new']);
  assert.equal(input().value, '/clear', 'the refused /clear stays in the editor');
});

const MARKETER = 'agent-12c3dee5bf';
const botTaskReply = (id, routine) => ({
  _tag: 'AssistantPart',
  key: id,
  turnKey: id,
  item: {
    kind: 'notice',
    id,
    text: '🛠 Session completed',
    at: DAY1,
    routine: { kind: 'task', name: 'x', ...routine },
  },
});
const botTaskReplies = [
  botTaskReply('r1', {
    status: 'completed',
    summary: 'Got it',
    agentId: MARKETER,
    target: 'session',
    sessionId: CLERK_HOME,
  }),
  botTaskReply('r2', { status: 'started', summary: '', agentId: MARKETER, target: 'session' }),
  botTaskReply('r3', { status: 'completed', summary: 'Plain', target: 'session' }),
];
function mountBotChat(t) {
  const render = rowHarness(t);
  const show = (list, agentMode = true) => renderRows(render, rowOptions(HOME, { agentMode }), list);
  const opened = captureOpenedSessions(t);
  const main = () => document.querySelector('main');
  return { show, opened, main };
}

test('bot-to-bot: the bot’s answer is the session completion card under its face and name; its words open in place and Open opens its chat', async (t) => {
  const { show, main, opened } = mountBotChat(t);
  await show(botTaskReplies.slice(0, 1));
  const card = main().querySelector('.mx-task-card');
  assert.ok(card, 'the completion card');
  assert.ok(card.querySelector('.mx-task-card-face'), 'the bot’s face');
  assert.equal(card.querySelector('.turn-changes-title strong').textContent, MARKETER);
  assert.equal(card.querySelector('.mx-task-card-meta').textContent, 'Session · Completed');
  assert.equal(card.querySelector('.mx-task-card-answer'), null, 'the answer is folded by default');
  await act(async () => card.querySelector('.mx-routine-more').click());
  assert.match(card.querySelector('.mx-task-card-answer').textContent, /Got it/);
  await act(async () => card.querySelector('.turn-changes-view').click());
  assert.equal(opened.at(-1), botTaskReplies[0].item.routine.sessionId);
});

test('a message another session or a bot sent is drawn as the user’s own under a tag that names the sender and opens where it came from', async (t) => {
  const { show, main } = mountBotChat(t);
  const opened = [];
  const onOpen = (event) => opened.push(event.detail.sessionId);
  window.addEventListener('mixdog:open-session-link', onOpen);
  t.after(() => window.removeEventListener('mixdog:open-session-link', onOpen));
  const { rowOf } = await import('../../../../packages/protocol-client/src/rows.ts');
  const row = (item) => ({ _tag: 'UserMessage', key: item.id, turnKey: item.id, item: rowOf(item) });
  const sent = (id, details) =>
    row({
      type: 'userMessage',
      id,
      content: [{ type: 'text', text: id }],
      details: { sender: 'lead', ...details },
      meta: { at: DAY1 },
    });
  const roomLine = (id, room) =>
    row({ type: 'roomRow', id, text: id, room: { kind: 'user', ...room }, meta: { at: DAY1 } });
  const fromSeat = {
    fromAgent: MARKETER,
    fromSession: roomMemberSessionId('release01', MARKETER),
    fromName: 'Marketer',
  };
  const own = [user('own-before', DAY1), user('own-after', DAY1)];
  /** By message: its tag's name, whether that is a bot's, and what a press on it opens. */
  const senders = [
    [sent('titled', { fromSession: DEV, fromName: 'Website work' }), 'Website work', false, DEV],
    [sent('untitled', { fromSession: 'sess_untitled' }), 'Session', false, 'sess_untitled'],
    [sent('older', {}), 'Session', false, undefined],
    [roomLine('room', { fromSession: 'sess_room', fromName: 'Launch notes' }), 'Launch notes', false, 'sess_room'],
    [roomLine('older-room', { fromSession: 'sess_old', fromName: 'Lead' }), 'Session', false, 'sess_old'],
    [sent('bot', { fromAgent: MARKETER, fromSession: CLERK_HOME, fromName: 'Marketer' }), 'Marketer', true, CLERK_HOME],
    [sent('bot-in-room', fromSeat), 'Marketer', true, ROOM],
    [roomLine('older-bot-in-room', fromSeat), 'Marketer', true, ROOM],
  ];
  const others = senders.map(([message]) => message);
  const bubble = (text) =>
    [...main().querySelectorAll('.message.user')].find(
      (node) => node.querySelector('.message-body').textContent === text
    );
  const drawn = (text) => (bubble(text).closest('.mx-chat-row') ?? bubble(text)).outerHTML;
  /** The message without its tag and its words. */
  const plain = (text) => {
    const node = bubble(text).cloneNode(true);
    node.querySelector('.message-source')?.remove();
    return node.outerHTML.replaceAll(text, '');
  };
  for (const agentMode of [true, false]) {
    const alone = [];
    for (const message of own) {
      await show([message], agentMode);
      alone.push(drawn(message.key));
    }
    await show([own[0], ...others, own[1]], agentMode);
    assert.deepEqual(
      own.map((message) => drawn(message.key)),
      alone,
      'the user’s own words: no sender, their own tail and time'
    );
    assert.match(bubble(own[0].key).querySelector('.message-user-foot .message-time').textContent, /^1:36\sPM$/);
    for (const [{ key }, name, bot, opens] of senders) {
      assert.equal(plain(key), plain(own[0].key), `${key}: its bubble, foot line and time are the user’s own`);
      const tag = bubble(key).querySelector('.message-source');
      const shown = tag.querySelector('span:not(.message-source-face, .sr-only, .message-source-name)');
      assert.equal(shown.textContent, name, key);
      const box = tag.querySelector('.message-source-name');
      const press = opens && (bot ? 'Open chat' : 'Open session');
      assert.equal(
        box.getAttribute('aria-label') ?? box.querySelector('.sr-only').textContent,
        press ? `Sent by ${name}, ${press}` : `Sent by ${name}`,
        `${key}: read as who sent it and what a press opens`
      );
      assert.equal(box.dataset.tooltip, press ? `${name} · ${press}` : name, `${key}: a cut name is whole there`);
      assert.equal(tag.querySelector('.message-source-face') !== null, bot, `${key}: a face is a bot’s sign`);
      opened.length = 0;
      await act(async () => tag.querySelector('button')?.click());
      assert.deepEqual(opened, opens ? [opens] : [], `${key}: the one that does not tell has no press`);
    }
  }
});

const SENT_LINE = 'Sent to Dev session · Working·Open';

const handedCall = (id, args, result) => ({
  kind: 'tool',
  id,
  name: 'session',
  args,
  result: JSON.stringify(result),
  status: 'done',
  startedAt: DAY1,
});
const handedSend = (id, sendId, result = {}, sessionId = DEV) =>
  handedCall(
    id,
    { action: 'send', session_id: sessionId, prompt: `prompt ${id}` },
    { sessionId, accepted: true, sendId, reportsBack: true, hop: 1, ...result }
  );
const handedRound = (key, items) => ({ _tag: 'ToolActivity', key, turnKey: 't1', items });
const handedReplied = {
  _tag: 'AssistantPart',
  key: 'a1',
  turnKey: 't1',
  item: { kind: 'assistant', id: 'a1', text: 'Handed it over', at: DAY1 },
};
const handedSent = handedRound('r1', [handedSend('s1', 'atask_1')]);
const handedRows = () => [user('u1', DAY1), handedSent, handedReplied];

async function mountHandoff(t) {
  const render = rowHarness(t);
  const options = rowOptions(HOME, { snapshot: { sessionId: HOME, busy: true } });
  const show = (rows, agentMode = true) => renderRows(render, { ...options, agentMode }, rows);
  const main = () => document.querySelector('main');
  const lines = () => [...main().querySelectorAll('.mx-handoff-line')].map((line) => line.textContent);
  const nodeOf = async (rows, index) => {
    let node;
    function Probe() {
      const { renderTranscriptRow } = useConversationRowRenderer(options);
      node = renderTranscriptRow(rows[index], index, rows);
      return null;
    }
    await render(React.createElement(Probe));
    return node;
  };
  const linesRow = () => [...main().children].findIndex((node) => node.querySelector('.mx-handoff-line'));
  const waiting = (ids) =>
    act(async () => publishCatalogApprovalSessions(ids.map((id) => ({ id, awaitingApproval: true }))));
  const opened = captureOpenedSessions(t);
  t.after(() => {
    publishSessionGlances([]);
    publishCatalogApprovalSessions([]);
  });
  await act(async () => publishSessionGlances([{ id: DEV, title: 'Dev session', preview: '', working: true }]));
  return { show, main, lines, nodeOf, linesRow, waiting, opened };
}

test('work handed to a session: once the reply lands the block sits under the reply bubble and its time, and Open opens the session', async (t) => {
  const { show, main, lines, linesRow, opened } = await mountHandoff(t);
  await show(handedRows());
  assert.deepEqual(lines(), [SENT_LINE]);
  assert.equal(linesRow(), 2, 'at the reply');
  const run = main().querySelector('.mx-chat-row[data-side="agent"]');
  const column = [...run.querySelector('.mx-chat-column').children];
  const at = (selector) => column.findIndex((node) => node.matches(selector));
  assert.match(run.querySelector('.mx-chat-line').textContent, /Handed it over/);
  assert.ok(at('.mx-chat-line') < at('.mx-handoff-block'), 'below the bubble');
  assert.equal(at('.mx-chat-time'), -1, 'the time is not its own block: it leads the hand-off line');
  const timed = run.querySelector('.mx-handoff-block');
  assert.ok(timed.querySelector(':scope > .mx-handoff-when > time.mx-chat-time'), 'time in the hand-off row');
  assert.equal(timed.dataset.timed, 'true');
  assert.equal(main().querySelector('.mx-bot-sent, .mx-routine-more'), null, 'no pill, no message disclosure');
  await act(async () => main().querySelector('.mx-handoff-line button').click());
  assert.equal(opened.at(-1), DEV);
});
