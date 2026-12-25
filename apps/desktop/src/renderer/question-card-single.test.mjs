import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { JSDOM } from 'jsdom';
import { easedAt, installHeightMotion, MOTION_MS } from './test-support/height-motion.mjs';

// react-dom decides at import time whether a DOM exists, so the globals come first.
const dom = new JSDOM('<!doctype html><div id="root"></div>', { url: 'https://mixdog.test/', pretendToBeVisual: true });
dom.window.Element.prototype.scrollIntoView = () => {};
dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
const decisions = [];
dom.window.mixdogDesktop = {
  resolveToolApprovalForSession: async (_session, _id, decision) => {
    decisions.push(decision);
    return true;
  },
};
for (const key of [
  'window',
  'document',
  'HTMLElement',
  'HTMLInputElement',
  'HTMLTextAreaElement',
  'HTMLButtonElement',
  'Element',
  'Node',
  'navigator',
]) {
  Object.defineProperty(globalThis, key, {
    configurable: true,
    value: key === 'window' ? dom.window : key === 'document' ? dom.window.document : dom.window[key],
  });
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { projectSettledTranscriptRows } = await import('./transcript-rows.ts');
const { transcriptRowNode } = await import('./conversation-support.tsx');
const { useConversationApprovals } = await import('./use-conversation-approvals.tsx');
const { hasUnsentInput } = await import('./unsent-input.ts');

const questions = [
  {
    question: 'Which?',
    header: 'W',
    multi_select: true,
    options: [
      { label: 'A', description: '' },
      { label: 'B', description: '' },
    ],
  },
];
const askUser = (id, result) => ({
  kind: 'tool',
  id: `item-${id}`,
  callId: id,
  name: 'ask_user',
  args: { questions },
  result,
});

/** Mounts the conversation rows for a changing snapshot; `answerQuestion` reads the latest hook result. */
async function mountRows(first) {
  const routeSessionIdRef = { current: String(first.sessionId) };
  const state = { approvals: null, snapshot: first };
  function Harness({ snapshot }) {
    const { items } = snapshot;
    state.approvals = useConversationApprovals(snapshot, routeSessionIdRef);
    let turn = '';
    const turnKeys = items.map((item) => {
      if (item.kind === 'user') turn = `turn:${item.id}`;
      return turn;
    });
    const rows = projectSettledTranscriptRows({ sessionKey: 's', items, turnKeys, failedTurns: new Set() }).rows;
    return React.createElement(
      'div',
      null,
      rows.map((row) =>
        React.createElement(
          'div',
          { key: row.key },
          transcriptRowNode(row, {
            disclosureScope: 's',
            optimisticActivityStartedAt: 0,
            readOnly: false,
            renderAssistantRow: () => 'assistant',
            retryDisabled: false,
            settledItems: items,
            settledTurnKeys: turnKeys,
            latestCompletion: undefined,
            snapshot,
            onRetryTurn() {},
            onOpenSettings() {},
            questionCard: state.approvals.questionCard,
          })
        )
      )
    );
  }
  const doc = dom.window.document;
  const root = createRoot(doc.getElementById('root'));
  await act(async () => root.render(React.createElement(Harness, { snapshot: first })));
  return {
    doc,
    state,
    show: (snapshot) => act(async () => root.render(React.createElement(Harness, { snapshot }))),
    done: () => act(async () => root.unmount()),
  };
}

test('a pick whose card is out of the list still holds a reload, until its question is over', async () => {
  const toolApproval = { id: 'ap-held', kind: 'question', toolCallId: 'held', args: { questions } };
  const asked = { sessionId: 's', busy: true, items: [askUser('held', null)], toolApproval };
  const ui = await mountRows(asked);
  try {
    await act(async () =>
      ui.doc.querySelector('.question-option').dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))
    );
    assert.equal(hasUnsentInput(), true);
    assert.equal(ui.state.approvals.questionId, 'ap-held');
    await ui.show({ ...asked, items: [] });
    assert.equal(ui.doc.querySelector('.question-card'), null);
    assert.equal(hasUnsentInput(), true);
    await ui.show({ ...asked, items: [], toolApproval: undefined });
    assert.equal(hasUnsentInput(), false);
    assert.equal(ui.state.approvals.questionId, '');
  } finally {
    await ui.done();
  }
});

test('a question paints nothing before its card, and the card names no title the model did not give', async () => {
  const bare = [{ question: 'Which?', header: '  ', options: [{ label: 'A', description: '' }] }];
  const call = { kind: 'tool', id: 'item-q', callId: 'q', name: 'ask_user', args: { questions: bare } };
  const ui = await mountRows({ sessionId: 's', busy: true, items: [call] });
  try {
    const rowBoxes = () => [...ui.doc.querySelectorAll('#root > div > div')];
    assert.ok(rowBoxes().length > 0);
    assert.ok(
      rowBoxes().every((box) => box.childNodes.length === 0),
      'the row paints nothing while the call arrives'
    );
    await ui.show({
      sessionId: 's',
      busy: true,
      items: [call],
      toolApproval: { id: 'ap-q', kind: 'question', toolCallId: 'q', args: { questions: bare } },
    });
    const card = ui.doc.querySelector('.question-card');
    assert.ok(card);
    assert.equal(card.querySelector('.question-title strong'), null, 'no title the model did not give');
    assert.equal(ui.doc.querySelector('.tool-activity'), null);
  } finally {
    await ui.done();
  }
});

test('a round with a question still waiting for its card shows its other calls without the question', async () => {
  const read = { kind: 'tool', id: 'item-r', callId: 'r', name: 'read', args: { path: 'a.ts' }, result: 'ok' };
  const items = [read, askUser('q-late', null)];
  const ui = await mountRows({ sessionId: 's', busy: true, items });
  try {
    const rounds = () => [...ui.doc.querySelectorAll('.tool-activity')];
    assert.equal(rounds().length, 1, 'the read keeps its row');
    assert.doesNotMatch(rounds()[0].textContent, /Question/, 'before any card');
    // The pending approval names another call that has not arrived yet.
    await ui.show({
      sessionId: 's',
      busy: true,
      items,
      toolApproval: { id: 'ap-o', kind: 'question', toolCallId: 'other', args: { questions } },
    });
    assert.equal(rounds().length, 1);
    assert.doesNotMatch(rounds()[0].textContent, /Question/, 'while another call holds the card');
  } finally {
    await ui.done();
  }
});

test('a remounted card (its call moved to another row) keeps the picks; an explicit call id never lands on another call', async () => {
  decisions.length = 0;
  const approval = { id: 'ap-2', kind: 'question', args: { questions } };
  const base = { sessionId: 's', busy: true };
  const ui = await mountRows({ ...base, items: [askUser('c1', null)], toolApproval: approval });
  try {
    await act(async () =>
      ui.doc.querySelector('.question-option').dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))
    );
    // A newer waiting call appears in another row: the approval names no call, so the card moves there.
    const later = [askUser('c1', null), { kind: 'assistant', id: 'a1', text: 'again' }, askUser('c2', null)];
    await ui.show({ ...base, items: later, toolApproval: approval });
    assert.equal(ui.doc.querySelectorAll('.question-card').length, 1);
    await ui.state.approvals.answerQuestion('hello');
    assert.deepEqual(decisions, [{ approved: true, answers: [{ selected: ['A'] }], reply: 'hello' }]);

    // An approval naming a call that has not arrived yet shows no card on another call.
    const named = { id: 'ap-3', kind: 'question', toolCallId: 'c-late', args: { questions } };
    await ui.show({ ...base, items: later, toolApproval: named });
    assert.equal(ui.doc.querySelectorAll('.question-card').length, 0);
    await ui.show({
      ...base,
      items: [...later, { kind: 'assistant', id: 'a2', text: 'x' }, askUser('c-late', null)],
      toolApproval: named,
    });
    assert.equal(ui.doc.querySelectorAll('.question-card').length, 1);
  } finally {
    await ui.done();
  }
});

const clickFirstOption = (ui) =>
  act(async () =>
    ui.doc.querySelector('.question-option').dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))
  );

test("after this device's accepted answer, a row move leaves no enabled card and no second submit", async () => {
  decisions.length = 0;
  const approval = { id: 'ap-4', kind: 'question', args: { questions } };
  const base = { sessionId: 's', busy: true, toolApproval: approval };
  const ui = await mountRows({ ...base, items: [askUser('c1', null)] });
  try {
    await clickFirstOption(ui);
    await act(async () =>
      ui.doc
        .querySelector('button[data-action="send"]')
        .dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))
    );
    assert.equal(decisions.length, 1);
    // The snapshot still holds the accepted approval; its card's row moves.
    const moved = [askUser('c1', null), { kind: 'assistant', id: 'a1', text: 'again' }, askUser('c2', null)];
    await ui.show({ ...base, items: moved });
    assert.equal(ui.doc.querySelectorAll('.question-card').length, 0, 'no card for an answered approval');
    assert.equal(ui.state.approvals.answerQuestion, null);
    assert.equal(ui.state.approvals.dismissQuestion, null);
    assert.equal(decisions.length, 1, 'no second submit');
  } finally {
    await ui.done();
  }
});

test('a reissued approval id (after the accepted one left the snapshot, result retained) can be answered again', async () => {
  decisions.length = 0;
  const approval = { id: 'ap-7', kind: 'question', args: { questions } };
  const result = { id: 'ap-7', approved: true };
  const base = { sessionId: 's', busy: true };
  const ui = await mountRows({ ...base, items: [askUser('c1', null)], toolApproval: approval });
  try {
    await clickFirstOption(ui);
    await act(async () =>
      ui.doc
        .querySelector('button[data-action="send"]')
        .dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))
    );
    assert.equal(decisions.length, 1);
    await ui.show({ ...base, items: [askUser('c1', null)], toolApproval: approval });
    assert.equal(ui.state.approvals.answerQuestion, null, 'still suppressed while the same instance is pending');
    await ui.show({ ...base, items: [askUser('c1', null)], toolApproval: undefined, toolApprovalResult: result });
    assert.equal(ui.doc.querySelectorAll('.question-card').length, 0);
    await ui.show({ ...base, items: [askUser('c1', null)], toolApproval: approval, toolApprovalResult: result });
    assert.equal(ui.doc.querySelectorAll('.question-card').length, 1, 'the reissued id shows its card');
    assert.equal(typeof ui.state.approvals.answerQuestion, 'function');
    await ui.state.approvals.answerQuestion('again');
    assert.equal(decisions.length, 2);
  } finally {
    await ui.done();
  }
});

test('drafts start empty for a new approval id; a composer answer after the explicit-id row vanished keeps the picks', async () => {
  decisions.length = 0;
  const base = { sessionId: 's', busy: true };
  const first = { id: 'ap-5', kind: 'question', toolCallId: 'c-a', args: { questions } };
  const ui = await mountRows({ ...base, items: [askUser('c-a', null)], toolApproval: first });
  try {
    await clickFirstOption(ui);
    assert.equal(ui.doc.querySelectorAll('.question-option[aria-checked="true"]').length, 1);
    // The named row is gone (not in the transcript for now): the picks still go with a reply.
    await ui.show({ ...base, items: [], toolApproval: first });
    assert.equal(ui.doc.querySelectorAll('.question-card').length, 0);
    await ui.state.approvals.answerQuestion('typed');
    assert.deepEqual(decisions, [{ approved: true, answers: [{ selected: ['A'] }], reply: 'typed' }]);

    // Another approval with the same question count starts from empty drafts.
    decisions.length = 0;
    const next = { id: 'ap-6', kind: 'question', toolCallId: 'c-b', args: { questions } };
    await ui.show({ ...base, items: [askUser('c-b', null)], toolApproval: next });
    assert.equal(ui.doc.querySelectorAll('.question-option[aria-checked="true"]').length, 0);
    await ui.state.approvals.answerQuestion('typed');
    assert.deepEqual(decisions, [{ approved: true, answers: [null], reply: 'typed' }]);
  } finally {
    await ui.done();
  }
});

/** A tool row's boxes in px: its call roll-up, a waiting question's card, an answered question's record. */
const questionLayout = (element) => {
  if (element.classList.contains('tool-activity')) return 40;
  if (element.classList.contains('question-card')) return 300;
  if (element.classList.contains('ask-user-record')) return 80;
  return undefined;
};

const near = (actual, expected, message) =>
  assert.ok(Math.abs(actual - expected) < 0.01, `${message}: ${actual} is not ${expected}`);

test('a question’s card coming into its round and turning into its record eases the row each time', async () => {
  const motion = installHeightMotion(dom.window, questionLayout);
  const approval = { id: 'ap-ease', kind: 'question', args: { questions } };
  const base = { sessionId: 's', busy: true };
  const read = { kind: 'tool', id: 'item-r', callId: 'r', name: 'read', args: { path: 'a.ts' }, result: 'ok' };
  const ui = await mountRows({ ...base, items: [read, askUser('c-ease', null)] });
  try {
    // The row's own box: the first seat in it (the card has one of its own inside).
    const row = () => motion.heightOf(ui.doc.querySelector('.height-seat'));
    assert.equal(row(), 40, 'the round shows its read alone while the question waits for its card');

    await ui.show({ ...base, items: [read, askUser('c-ease', null)], toolApproval: approval });
    assert.equal(ui.doc.querySelectorAll('.question-card').length, 1, 'the card shows at once');
    assert.equal(row(), 40, 'the row starts at the read’s height');
    await act(async () => motion.frame(90));
    near(row(), easedAt(40, 340, 90), 'halfway through the clock the row is where the curve puts it');
    await act(async () => motion.frame(MOTION_MS - 90));
    assert.equal(row(), 340);

    await ui.show({ ...base, items: [read, askUser('c-ease', 'User has answered your questions: "Which?"="A".')] });
    assert.equal(ui.doc.querySelectorAll('.question-card').length, 0, 'the card is gone at once');
    assert.equal(ui.doc.querySelectorAll('.ask-user-record').length, 1, 'its record shows at once');
    assert.equal(row(), 340, 'the row starts at the card’s height');
    await act(async () => motion.frame(60));
    near(row(), easedAt(340, 120, 60), 'a third of the way');
    await act(async () => motion.frame(MOTION_MS - 60));
    assert.equal(row(), 120, 'it ends at the record’s height');
    assert.equal(motion.queued(), 0, 'nothing is left moving');
  } finally {
    await ui.done();
    motion.restore();
  }
});

test('a question left without a result does not get a second card that wipes the picks of the pending one', async () => {
  decisions.length = 0;
  // An older ask_user never got its result; the pending approval belongs to the newer call.
  const items = [
    askUser('call-old', null),
    { kind: 'assistant', id: 'a1', text: 'asking again' },
    askUser('call-new', null),
  ];
  const snapshot = {
    sessionId: 's',
    busy: true,
    items,
    toolApproval: { id: 'ap-1', kind: 'question', toolCallId: 'call-new', args: { questions } },
  };
  let turn = '';
  const turnKeys = items.map((item) => {
    if (item.kind === 'user') turn = `turn:${item.id}`;
    return turn;
  });
  const rows = projectSettledTranscriptRows({ sessionKey: 's', items, turnKeys, failedTurns: new Set() }).rows;
  const routeSessionIdRef = { current: 's' };
  let approvals;
  function Harness({ tick }) {
    approvals = useConversationApprovals(snapshot, routeSessionIdRef);
    return React.createElement(
      'div',
      { 'data-tick': tick },
      rows.map((row) =>
        React.createElement(
          'div',
          { key: row.key },
          transcriptRowNode(row, {
            disclosureScope: 's',
            optimisticActivityStartedAt: 0,
            readOnly: false,
            renderAssistantRow: () => 'assistant',
            retryDisabled: false,
            settledItems: items,
            settledTurnKeys: turnKeys,
            latestCompletion: undefined,
            snapshot,
            onRetryTurn() {},
            onOpenSettings() {},
            questionCard: approvals.questionCard,
          })
        )
      )
    );
  }
  const doc = dom.window.document;
  const root = createRoot(doc.getElementById('root'));
  try {
    await act(async () => root.render(React.createElement(Harness, { tick: 0 })));
    assert.equal(doc.querySelectorAll('.question-card').length, 1, 'one card for the one pending approval');
    await act(async () =>
      doc.querySelector('.question-option').dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))
    );
    // A later render of the conversation (a background notice) must keep the pick.
    await act(async () => root.render(React.createElement(Harness, { tick: 1 })));
    await approvals.answerQuestion('hello');
    assert.deepEqual(decisions, [{ approved: true, answers: [{ selected: ['A'] }], reply: 'hello' }]);
  } finally {
    await act(async () => root.unmount());
  }
});

const twoQuestions = [
  {
    question: 'Which?',
    header: 'W',
    multi_select: true,
    options: [
      { label: 'A', description: '' },
      { label: 'B', description: '' },
    ],
  },
  {
    question: 'Where?',
    header: 'P',
    multi_select: true,
    options: [
      { label: 'Here', description: '' },
      { label: 'There', description: '' },
    ],
  },
];
const clickPrimary = (ui) =>
  act(async () =>
    ui.doc.querySelector('button[data-primary]').dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))
  );

const threeQuestions = [
  ...twoQuestions,
  {
    question: 'When?',
    header: 'T',
    multi_select: true,
    options: [
      { label: 'Now', description: '' },
      { label: 'Later', description: '' },
    ],
  },
];
// ── A question that ended, drawn from the session projection a core feeds ──

const { connect } = await import('../../../../packages/protocol-client/src/client.ts');
const { MockNetwork } = await import('../../../../packages/protocol-client/src/mock.ts');
const { sessionReducer, sessionStateOf } = await import('../../../../packages/protocol-client/src/session-state.ts');
const clientOptions = JSON.parse(
  readFileSync(new URL('../../../../packages/protocol-client/conformance/options.json', import.meta.url), 'utf8')
);

const T = 'turn-1';
/** An ask_user call as the core folds it: running, or, with `output`, ended with that result. */
const askCall = (callId, asked, output, status = 'completed') => ({
  type: 'toolCall',
  id: `itm-${callId}`,
  name: 'ask_user',
  input: { questions: asked },
  ...(output === undefined ? {} : { output }),
  run: {
    callId,
    startedAt: 2,
    count: 1,
    live: true,
    ...(output === undefined ? { completedCount: 0 } : { result: output, completedAt: 3, completedCount: 1 }),
  },
  meta: { turnId: T, at: 2, ...(output === undefined ? {} : { status }) },
});
/** The core's request for the question of call `callId`, asked by `thread` and shown on `surface`. */
const questionRequest = (callId, asked, { thread = 'lead', surface } = {}) => ({
  threadId: thread,
  ...(surface ? { surfaceThreadId: surface, chain: [surface] } : {}),
  turnId: T,
  itemId: callId,
  requestedAt: 10,
  order: 1,
  card: { id: `itm_${callId}`, kind: 'question', toolCallId: callId, sessionId: thread, args: { questions: asked } },
});
const decided = (decision, device) => ({ kind: 'decided', decision, device, connectionKind: 'phone', at: 20 });
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

/** A core behind the desktop's own session projection (protocol-client), which follows `threads`. */
async function coreSession(threads) {
  const net = new MockNetwork();
  const connecting = connect({
    target: { id: 'local' },
    connector: net,
    clientInfo: clientOptions.clientInfo,
    capabilities: clientOptions.capabilities,
    threadReducer: sessionReducer,
    clock: { sleep: () => Promise.resolve() },
    random: () => 0,
    // A fold that never spends its turn's time is done before `tick()` ends.
    turn: { now: () => 0 },
  });
  const conn = await net.accept();
  const init = JSON.parse(await conn.nextSent());
  conn.serverSend({ id: init.id, result: { ...clientOptions.initializeResult, serverInstanceId: 's1' } });
  await conn.nextSent(); // initialized
  const client = await connecting;
  const feeds = new Map();
  for (const id of threads) {
    const resumed = client.resumeThread(id, { lastItems: 50 });
    const resume = JSON.parse(await conn.nextSent());
    conn.serverSend({
      id: resume.id,
      result: { thread: { id }, subscription: { id: `sub-${id}`, mode: 'snapshot', epoch: `e-${id}`, startSeq: 1 } },
    });
    await resumed;
    feeds.set(id, { epoch: `e-${id}`, seq: 0 });
  }
  const changed = (threadId) =>
    new Promise((done) => {
      const off = client.store.subscribe((change) => {
        if (change.type !== 'thread' || change.threadId !== threadId) return;
        off();
        done();
      });
    });
  const heard = (type) =>
    new Promise((done) => {
      const off = client.on((event) => {
        if (event.type !== type) return;
        off();
        done();
      });
    });
  const send = (threadId, method, params) => {
    const at = feeds.get(threadId);
    conn.serverSend({
      method,
      params: { threadId, ...params },
      feed: { id: threadId, epoch: at.epoch, seq: at.seq++ },
    });
  };
  const core = {
    client,
    state: (threadId) => sessionStateOf(client, threadId),
    async feed(threadId, method, params) {
      const folded = changed(threadId);
      send(threadId, method, params);
      await folded;
    },
    snapshot: (threadId) => core.feed(threadId, 'thread/snapshot', { thread: { id: threadId }, items: [], state: {} }),
    /** A snapshot of another epoch (a resync) whose fold waits on the blob it carries: the blob's read, unanswered. */
    async resnapshot(threadId, params) {
      const at = feeds.get(threadId);
      at.epoch = `${at.epoch}+`;
      at.seq = 0;
      send(threadId, 'thread/snapshot', { thread: { id: threadId }, ...params });
      const read = JSON.parse(await conn.nextSent());
      assert.equal(read.method, 'blob/read', 'the fold waits on this read');
      return {
        async answer(text) {
          const folded = changed(threadId);
          conn.serverSend({ id: read.id, result: { bytesB64: Buffer.from(text).toString('base64') } });
          await folded;
        },
      };
    },
    async offer(id, params) {
      const offered = heard('serverRequest');
      conn.serverSend({ id, method: 'item/tool/requestUserInput', params });
      await offered;
    },
    async resolve(requestId, threadId, resolution) {
      const resolved = heard('serverRequestResolved');
      conn.serverSend({ method: 'serverRequest/resolved', params: { threadId, requestId, resolution } });
      await resolved;
    },
    /** This device's next answer, as it reaches the core; `reply` is the core's acceptance. */
    async nextAnswer() {
      const sent = JSON.parse(await conn.nextSent());
      assert.equal(sent.method, 'thread/approval/answer');
      return {
        params: sent.params,
        reply: (accepted) =>
          act(async () => {
            conn.serverSend({ id: sent.id, result: { accepted } });
            await tick();
          }),
      };
    },
    close: () => client.close(),
  };
  return core;
}

/** This device's answers reach `core` as the desktop sends them (capability-route `resolveToolApproval`): to the request whose
 *  card the pane shows, through `thread/approval/answer`. Returns the restore. */
function answerThrough(core) {
  const original = dom.window.mixdogDesktop.resolveToolApprovalForSession;
  dom.window.mixdogDesktop.resolveToolApprovalForSession = async (_sessionId, id, decision) => {
    decisions.push(decision);
    const asked = core.client.pendingServerRequests().find((request) => request.params.card?.id === id);
    if (!asked) return false;
    const answered = await core.client.call('thread/approval/answer', {
      threadId: asked.params.threadId,
      approvalId: String(asked.id),
      result: decision,
    });
    return answered?.accepted === true;
  };
  return () => {
    dom.window.mixdogDesktop.resolveToolApprovalForSession = original;
  };
}

/** Every question card the conversation shows, as its reader sees it: live or answered, its header line, its rows (the
 *  question, then each answer shown) and its note. */
const shownCards = (doc) =>
  [...doc.querySelectorAll('.question-card, .ask-user-record')].map((card) => ({
    live: card.classList.contains('question-card'),
    head: card.querySelector('.question-head')?.textContent ?? '',
    meta: card.querySelectorAll('.question-head .question-meta').length,
    rows: [...card.querySelectorAll('.ask-user-record-question')].map((row) => [
      row.querySelector('.ask-user-record-q')?.textContent ?? '',
      ...[...row.querySelectorAll('.ask-user-record-chip, .ask-user-record-typed, .ask-user-record-none')].map(
        (answer) => answer.textContent
      ),
    ]),
    note: card.querySelector('.ask-user-record-note')?.textContent ?? '',
  }));
const answeredCard = (head, rows, note = '') => ({ live: false, head, meta: 0, rows, note });
const clickSend = (ui) =>
  act(async () =>
    ui.doc
      .querySelector('button[data-action="send"]')
      .dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))
  );

/** The conversation of `threadId` as `core` projects it, rendered again at each `view`. */
async function conversationOf(core, threadId) {
  const ui = await mountRows(core.state(threadId));
  return {
    ui,
    async view() {
      await ui.show(core.state(threadId));
      assert.equal(ui.doc.querySelectorAll('.tool-activity').length, 0, 'no question shows as a tool row');
      return shownCards(ui.doc);
    },
  };
}

const PICKED_A =
  'User has answered your questions: "Which?"="A"; "Where?"=(no answer). You can now continue with these answers in mind.';

test('two questions in sequence: the first answer keeps its rows while the next is asked and answered, until each record lands', async () => {
  decisions.length = 0;
  const core = await coreSession(['lead']);
  const restore = answerThrough(core);
  await core.snapshot('lead');
  await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c1', twoQuestions) });
  await core.offer('q1', questionRequest('c1', twoQuestions));
  const { ui, view } = await conversationOf(core, 'lead');
  try {
    assert.deepEqual(
      (await view()).map((card) => card.live),
      [true]
    );
    await core.resolve('q1', 'lead', decided({ approved: true, answers: [{ selected: ['A'] }, null] }, 'Pixel 9'));
    const first = answeredCard('✓2 questions answered', [
      ['Which?', 'A'],
      ['Where?', 'No answer'],
    ]);
    assert.deepEqual(await view(), [first]);

    // The next question is asked before the first one's record lands, and answered here.
    await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c2', questions) });
    await core.offer('q2', questionRequest('c2', questions));
    assert.deepEqual(
      (await view()).map((card) => (card.live ? 'live' : card)),
      [first, 'live']
    );
    await clickFirstOption(ui);
    await clickSend(ui);
    const answer = await core.nextAnswer();
    assert.deepEqual(answer.params.result, { approved: true, answers: [{ selected: ['A'] }] });
    await answer.reply(true);
    const second = answeredCard('✓Which?', [['', 'A']]);
    assert.deepEqual(await view(), [first, second]);

    // The records land, the first one last.
    const pickedOne =
      'User has answered your questions: "Which?"="A". You can now continue with these answers in mind.';
    await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c2', questions, pickedOne) });
    assert.deepEqual(await view(), [first, second]);
    await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c1', twoQuestions, PICKED_A) });
    assert.deepEqual(await view(), [first, second]);
  } finally {
    restore();
    await ui.done();
    await core.close();
  }
});

test("a sub-agent's question holds its answer in the sub-agent's own transcript, the only one with its call", async () => {
  // The core shows the card on the top-level chat (directory.rs `lineage_of`), whose transcript keeps its own `agent` call and
  // task result, never the sub-agent's rows.
  const core = await coreSession(['lead', 'child']);
  await core.snapshot('lead');
  await core.snapshot('child');
  const own = { id: 'itm_own', approved: true, device: '', at: 1 };
  await core.feed('lead', 'thread/approvals/updated', { value: { toolApprovalResult: own } });
  await core.feed('child', 'item/completed', { turnId: T, item: askCall('cd', twoQuestions) });
  await core.offer('qd', questionRequest('cd', twoQuestions, { thread: 'child', surface: 'lead' }));
  assert.equal(core.state('lead').toolApproval?.id, 'itm_cd', 'the top-level chat shows the card');
  const { ui, view } = await conversationOf(core, 'child');
  try {
    const answers = [{ selected: ['B'] }, { selected: ['There'], text: 'soon' }];
    await core.resolve('qd', 'child', decided({ approved: true, answers }, 'Pixel 9'));
    const held = answeredCard('✓2 questions answered', [
      ['Which?', 'B'],
      ['Where?', 'There', 'soon'],
    ]);
    assert.deepEqual(await view(), [held]);
    assert.equal(core.state('lead').toolApproval, null);
    assert.deepEqual(core.state('lead').toolApprovalResult, own, "the parent's last result is still its own");
    assert.equal(
      core.state('lead').shownApprovalResult?.id,
      'itm_cd',
      'the parent is told how the card it showed ended'
    );
    assert.equal(
      core.client.store.thread('lead')?.state.heldQuestions,
      undefined,
      'the parent holds nothing of the call'
    );
    assert.equal(core.state('child').toolApprovalResult?.id, 'itm_cd');

    // The record lands in the sub-agent's transcript: it shows the same card, and nothing of the question is held anymore.
    const output =
      'User has answered your questions: "Which?"="B"; "Where?"="There" + "soon" (typed). You can now continue with these answers in mind.';
    await core.feed('child', 'item/completed', { turnId: T, item: askCall('cd', twoQuestions, output) });
    assert.deepEqual(await view(), [held]);
    assert.equal(core.client.store.thread('child')?.state.heldQuestions, undefined);
    await core.feed('child', 'thread/approvals/updated', {
      value: { toolApprovalResult: { id: 'itm_cd', approved: true, device: 'Pixel 9', at: 20 } },
    });
    assert.deepEqual(core.state('lead').toolApprovalResult, own);
  } finally {
    await ui.done();
    await core.close();
  }
});

test('a snapshot still folding when the question ends keeps the answer it was taken before', async () => {
  const core = await coreSession(['lead']);
  await core.snapshot('lead');
  await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c1', twoQuestions) });
  await core.offer('q1', questionRequest('c1', twoQuestions));
  const { ui, view } = await conversationOf(core, 'lead');
  try {
    assert.deepEqual(
      (await view()).map((card) => card.live),
      [true]
    );
    const title = { blob: { digest: 'title', bytes: 2, mediaType: 'text/plain' } };
    const folding = await core.resnapshot('lead', { items: [askCall('c1', twoQuestions)], state: { title } });
    await core.resolve(
      'q1',
      'lead',
      decided({ approved: true, answers: [{ selected: ['A'] }, { selected: ['Here'] }] }, 'Pixel 9')
    );
    const held = answeredCard('✓2 questions answered', [
      ['Which?', 'A'],
      ['Where?', 'Here'],
    ]);
    assert.deepEqual(await view(), [held]);
    await folding.answer('ok');
    assert.equal(core.state('lead').desktopSessionTitle, 'ok', 'the snapshot replaced the fold');
    assert.deepEqual(await view(), [held]);
    const output =
      'User has answered your questions: "Which?"="A"; "Where?"="Here". You can now continue with these answers in mind.';
    await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c1', twoQuestions, output) });
    assert.deepEqual(await view(), [held]);
  } finally {
    await ui.done();
    await core.close();
  }
});

test('with a core whose result carries no answer, a reply-only answer shows its one row in either notification order', async () => {
  const held = answeredCard('✓3 questions answered', [['Sent message', 'keep it short']]);
  const replied = 'User replied in chat: "keep it short". You can now continue with these answers in mind.';
  for (const order of ['resolution first', 'result first']) {
    const core = await coreSession(['lead']);
    await core.snapshot('lead');
    await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c3', threeQuestions) });
    await core.offer('q3', questionRequest('c3', threeQuestions));
    const { ui, view } = await conversationOf(core, 'lead');
    const olderResult = () =>
      core.feed('lead', 'thread/approvals/updated', {
        value: { toolApprovalResult: { id: 'itm_c3', approved: true, device: 'Pixel 9', at: 20 } },
      });
    try {
      if (order === 'result first') {
        await olderResult();
        assert.deepEqual(
          (await view()).map((card) => card.live),
          [true],
          `${order}: the card waits for its resolution`
        );
      }
      await core.resolve(
        'q3',
        'lead',
        decided({ approved: true, answers: [null, null, null], reply: 'keep it short' }, 'Pixel 9')
      );
      assert.deepEqual(await view(), [held], order);
      if (order === 'resolution first') {
        await olderResult();
        assert.deepEqual(await view(), [held], order);
      }
      await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c3', threeQuestions, replied) });
      assert.deepEqual(await view(), [held], order);
    } finally {
      await ui.done();
      await core.close();
    }
  }
});

test('on a narrow layout, an answer from a device with a long name has the header and rows of its record', async () => {
  const root = dom.window.document.documentElement;
  root.setAttribute('data-mixdog-mobile-tabs', '');
  const core = await coreSession(['lead']);
  await core.snapshot('lead');
  await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c1', twoQuestions) });
  await core.offer('q1', questionRequest('c1', twoQuestions));
  const { ui, view } = await conversationOf(core, 'lead');
  try {
    const device = 'Pixel 9 Pro XL of the family living room, the one by the window';
    await core.resolve('q1', 'lead', decided({ approved: true, answers: [{ selected: ['A'] }, null] }, device));
    const held = await view();
    assert.deepEqual(held, [
      answeredCard('✓2 questions answered', [
        ['Which?', 'A'],
        ['Where?', 'No answer'],
      ]),
    ]);
    await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c1', twoQuestions, PICKED_A) });
    assert.deepEqual(await view(), held);
  } finally {
    root.removeAttribute('data-mixdog-mobile-tabs');
    await ui.done();
    await core.close();
  }
});

test('a question the core ends without an answer (timed out, stopped) shows the note and rows of its record', async () => {
  const closed = answeredCard(
    '?Agent question',
    [
      ['Which?', 'No answer'],
      ['Where?', 'No answer'],
    ],
    'Question closed · the agent decided'
  );
  for (const [label, resolution, output, status] of [
    [
      'timed out',
      { kind: 'timedOut', at: 20 },
      'User closed the questions without answering. Proceed with your best judgment; ask again only if something new depends on it.',
      'completed',
    ],
    ['stopped', { kind: 'interrupted', at: 20 }, 'Cancelled', 'interrupted'],
  ]) {
    const core = await coreSession(['lead']);
    await core.snapshot('lead');
    await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c1', twoQuestions) });
    await core.offer('q1', questionRequest('c1', twoQuestions));
    const { ui, view } = await conversationOf(core, 'lead');
    try {
      await core.resolve('q1', 'lead', resolution);
      assert.deepEqual(await view(), [closed], label);
      await core.feed('lead', 'thread/runtime/updated', { value: { busy: false } });
      assert.deepEqual(await view(), [closed], `${label}, idle`);
      await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c1', twoQuestions, output, status) });
      assert.deepEqual(await view(), [closed], `${label}, recorded`);
    } finally {
      await ui.done();
      await core.close();
    }
  }
});

test("this device's answer holds as its own whichever of its reply and the core's resolution comes first; a lost race shows the winner's", async () => {
  decisions.length = 0;
  const core = await coreSession(['lead']);
  const restore = answerThrough(core);
  await core.snapshot('lead');
  await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c1', twoQuestions) });
  await core.offer('q1', questionRequest('c1', twoQuestions));
  const { ui, view } = await conversationOf(core, 'lead');
  try {
    await clickFirstOption(ui);
    await clickPrimary(ui);
    await clickPrimary(ui);
    const answer = await core.nextAnswer();
    assert.deepEqual(answer.params.result, { approved: true, answers: [{ selected: ['A'] }, null] });
    // The core resolves the request before its reply to this device arrives.
    await core.resolve('q1', 'lead', decided(answer.params.result, 'DESKTOP-7'));
    const mine = answeredCard('✓2 questions answered', [
      ['Which?', 'A'],
      ['Where?', 'No answer'],
    ]);
    assert.deepEqual(await view(), [mine]);
    await answer.reply(true);
    assert.deepEqual(await view(), [mine]);
    await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c1', twoQuestions, PICKED_A) });
    assert.deepEqual(await view(), [mine]);

    // A phone's reply-only answer wins while this device's answer is out.
    await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c2', threeQuestions) });
    await core.offer('q2', questionRequest('c2', threeQuestions));
    assert.deepEqual(
      (await view()).map((card) => (card.live ? 'live' : card)),
      [mine, 'live']
    );
    await clickFirstOption(ui);
    await clickPrimary(ui);
    await clickPrimary(ui);
    await clickPrimary(ui);
    const lost = await core.nextAnswer();
    await core.resolve(
      'q2',
      'lead',
      decided({ approved: true, answers: [null, null, null], reply: 'phone won' }, 'Pixel 9')
    );
    const winner = answeredCard('✓3 questions answered', [['Sent message', 'phone won']]);
    assert.deepEqual(await view(), [mine, winner]);
    await lost.reply(false);
    assert.deepEqual(await view(), [mine, winner]);
    const replied = 'User replied in chat: "phone won". You can now continue with these answers in mind.';
    await core.feed('lead', 'item/completed', { turnId: T, item: askCall('c2', threeQuestions, replied) });
    assert.deepEqual(await view(), [mine, winner]);
  } finally {
    restore();
    await ui.done();
    await core.close();
  }
});
