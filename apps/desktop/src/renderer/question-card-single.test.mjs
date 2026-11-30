import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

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
  const routeSessionIdRef = { current: 's' };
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
const askUserMulti = (id, result) => ({
  kind: 'tool',
  id: `item-${id}`,
  callId: id,
  name: 'ask_user',
  args: { questions: twoQuestions },
  result,
});
function recordShape(doc) {
  const card = doc.querySelector('.ask-user-record');
  assert.ok(card, 'AskUserRecord must be mounted');
  return {
    bands: card.children.length,
    heads: card.querySelectorAll('.question-head').length,
    questions: card.querySelectorAll('.ask-user-record-question').length,
    notes: card.querySelectorAll('.ask-user-record-note').length,
  };
}

const clickPrimary = (ui) =>
  act(async () =>
    ui.doc
      .querySelector('button[data-primary]')
      .dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true }))
  );
const recordChips = (doc) => [...doc.querySelectorAll('.ask-user-record .ask-user-record-chip')].map((el) => el.textContent);

test('answered ask_user transitions directly into AskUserRecord with identical line count to the real record', async () => {
  decisions.length = 0;
  const approval = { id: 'ap-keep', kind: 'question', toolCallId: 'c-keep', args: { questions: twoQuestions } };
  const base = { sessionId: 's', busy: true };
  const ui = await mountRows({ ...base, items: [askUserMulti('c-keep', null)], toolApproval: approval });
  const surfaceCount = () => ui.doc.querySelectorAll('.question-card, .ask-user-record').length;
  try {
    assert.equal(ui.doc.querySelectorAll('.question-card').length, 1);
    assert.equal(surfaceCount(), 1);
    await clickFirstOption(ui);
    await clickPrimary(ui); // Step 1 -> 2 (next)
    await clickPrimary(ui); // Step 2 -> send
    // Still holding toolApproval before server clears it: AskUserRecord immediately takes the slot, no tool row flash.
    assert.equal(ui.doc.querySelectorAll('.question-card').length, 0);
    assert.equal(ui.doc.querySelectorAll('.tool-activity').length, 0);
    assert.equal(surfaceCount(), 1);
    const heldBeforeClear = recordShape(ui.doc);
    assert.deepEqual(heldBeforeClear, { bands: 3, heads: 1, questions: 2, notes: 0 });
    assert.deepEqual(recordChips(ui.doc), ['A']);

    // Server clears toolApproval before the ask_user tool result lands: AskUserRecord keeps the same line count.
    await ui.show({ ...base, items: [askUserMulti('c-keep', null)], toolApproval: null });
    assert.equal(ui.doc.querySelectorAll('.tool-activity').length, 0);
    assert.equal(surfaceCount(), 1);
    const heldAfterClear = recordShape(ui.doc);

    // Tool result finally lands: real record has identical line count.
    await ui.show({
      ...base,
      items: [
        askUserMulti(
          'c-keep',
          'User has answered your questions: "Which?"="A"; "Where?"=(no answer). You can now continue with these answers in mind.'
        ),
      ],
      toolApproval: null,
    });
    const real = recordShape(ui.doc);
    assert.deepEqual(heldBeforeClear, real);
    assert.deepEqual(heldAfterClear, real);
    assert.deepEqual(recordChips(ui.doc), ['A']);
    assert.equal(surfaceCount(), 1);
  } finally {
    await ui.done();
  }
});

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
const askUserThree = (id, result) => ({
  kind: 'tool',
  id: `item-${id}`,
  callId: id,
  name: 'ask_user',
  args: { questions: threeQuestions },
  result,
});
function recordRows(doc) {
  const card = doc.querySelector('.ask-user-record');
  assert.ok(card, 'AskUserRecord must be mounted');
  return {
    bands: card.children.length,
    heads: card.querySelectorAll('.question-head').length,
    notes: card.querySelectorAll('.ask-user-record-note').length,
    rows: [...card.querySelectorAll('.ask-user-record-question')].map((row) => ({
      isReply: row.hasAttribute('data-reply'),
      q: row.querySelector('.ask-user-record-q')?.textContent ?? '',
      chips: [...row.querySelectorAll('.ask-user-record-chip')].map((el) => el.textContent),
      typed: row.querySelector('.ask-user-record-typed')?.textContent ?? '',
      none: row.querySelector('.ask-user-record-none')?.textContent ?? '',
    })),
  };
}

test('ask_user answered on another device equals the real record row for row for reply-only, picks plus reply, and picks only', async () => {
  decisions.length = 0;
  const cases = [
    {
      label: 'reply-only from phone',
      id: 'ap-remote-reply',
      callId: 'c-remote-reply',
      result: {
        id: 'ap-remote-reply',
        approved: true,
        device: 'Pixel 9',
        at: 10,
        answers: [null, null, null],
        reply: 'keep it short',
      },
      realResult: 'User replied in chat: "keep it short". You can now continue with these answers in mind.',
      expectedBands: 2,
      expectedRowCount: 1,
    },
    {
      label: 'picks plus reply from phone',
      id: 'ap-remote-both',
      callId: 'c-remote-both',
      result: {
        id: 'ap-remote-both',
        approved: true,
        device: 'Pixel 9',
        at: 11,
        answers: [{ selected: ['A'] }, null, null],
        reply: 'keep it short',
      },
      realResult:
        'User replied in chat: "keep it short". User has answered your questions: "Which?"="A"; "Where?"=(no answer); "When?"=(no answer). You can now continue with these answers in mind.',
      expectedBands: 3,
      expectedRowCount: 2,
    },
    {
      label: 'picks only from phone',
      id: 'ap-remote-picks',
      callId: 'c-remote-picks',
      result: {
        id: 'ap-remote-picks',
        approved: true,
        device: 'Pixel 9',
        at: 12,
        answers: [{ selected: ['A'] }, { selected: ['There'], text: 'soon' }, null],
      },
      realResult:
        'User has answered your questions: "Which?"="A"; "Where?"="There" + "soon" (typed); "When?"=(no answer). You can now continue with these answers in mind.',
      expectedBands: 4,
      expectedRowCount: 3,
    },
  ];

  for (const tc of cases) {
    const approval = { id: tc.id, kind: 'question', toolCallId: tc.callId, args: { questions: threeQuestions } };
    const base = { sessionId: `s-${tc.id}`, busy: true };
    const ui = await mountRows({ ...base, items: [askUserThree(tc.callId, null)], toolApproval: approval });
    const surfaceCount = () => ui.doc.querySelectorAll('.question-card, .ask-user-record').length;
    try {
      assert.equal(ui.doc.querySelectorAll('.question-card').length, 1, tc.label);
      await ui.show({
        ...base,
        items: [askUserThree(tc.callId, null)],
        toolApproval: null,
        toolApprovalResult: tc.result,
      });
      assert.equal(ui.doc.querySelectorAll('.question-card').length, 0, tc.label);
      assert.equal(ui.doc.querySelectorAll('.tool-activity').length, 0, tc.label);
      assert.equal(surfaceCount(), 1, tc.label);
      const held = recordRows(ui.doc);
      assert.equal(held.bands, tc.expectedBands, `${tc.label} bands`);
      assert.equal(held.rows.length, tc.expectedRowCount, `${tc.label} row count`);
      assert.match(ui.doc.querySelector('.ask-user-record').textContent, /Resolved on another device · from Pixel 9/, tc.label);

      await ui.show({
        ...base,
        items: [askUserThree(tc.callId, tc.realResult)],
        toolApproval: null,
        toolApprovalResult: tc.result,
      });
      const real = recordRows(ui.doc);
      assert.deepEqual(held, real, `${tc.label}: held card must equal real record row for row`);
      assert.equal(surfaceCount(), 1, tc.label);
    } finally {
      await ui.done();
    }
  }
});

test('ask_user answered on another device without answers/reply (older core) falls back to placeholder per question', async () => {
  decisions.length = 0;
  const approval = { id: 'ap-remote-old', kind: 'question', toolCallId: 'c-remote-old', args: { questions: twoQuestions } };
  const base = { sessionId: 's-remote-old', busy: true };
  const ui = await mountRows({ ...base, items: [askUserMulti('c-remote-old', null)], toolApproval: approval });
  const surfaceCount = () => ui.doc.querySelectorAll('.question-card, .ask-user-record').length;
  try {
    await ui.show({
      ...base,
      items: [askUserMulti('c-remote-old', null)],
      toolApproval: null,
      toolApprovalResult: { id: 'ap-remote-old', approved: true, device: 'Pixel 9' },
    });
    assert.equal(ui.doc.querySelectorAll('.question-card').length, 0);
    assert.equal(ui.doc.querySelectorAll('.tool-activity').length, 0, 'no raw tool row flash');
    const held = recordShape(ui.doc);
    assert.deepEqual(held, { bands: 3, heads: 1, questions: 2, notes: 0 });
    assert.equal(ui.doc.querySelectorAll('.ask-user-record .ask-user-record-none').length, 2, 'placeholder per question');
    assert.match(ui.doc.querySelector('.ask-user-record').textContent, /Resolved on another device · from Pixel 9/);
    assert.equal(surfaceCount(), 1);

    await ui.show({
      ...base,
      items: [
        askUserMulti(
          'c-remote-old',
          'User has answered your questions: "Which?"="B"; "Where?"="There". You can now continue with these answers in mind.'
        ),
      ],
      toolApproval: null,
      toolApprovalResult: { id: 'ap-remote-old', approved: true, device: 'Pixel 9' },
    });
    const real = recordShape(ui.doc);
    assert.deepEqual(held, real);
    assert.deepEqual(recordChips(ui.doc), ['B', 'There']);
    assert.equal(surfaceCount(), 1);
  } finally {
    await ui.done();
  }
});

test('ask_user timed out holds the exact line count of the real timed-out record', async () => {
  decisions.length = 0;
  const approval = { id: 'ap-timeout', kind: 'question', toolCallId: 'c-timeout', args: { questions: twoQuestions } };
  const base = { sessionId: 's-timeout', busy: true };
  const ui = await mountRows({ ...base, items: [askUserMulti('c-timeout', null)], toolApproval: approval });
  try {
    await ui.show({
      ...base,
      items: [askUserMulti('c-timeout', null)],
      toolApproval: null,
      toolApprovalResult: { id: 'ap-timeout', approved: false, device: '', expired: true },
    });
    const held = recordShape(ui.doc);
    assert.deepEqual(held, { bands: 4, heads: 1, questions: 2, notes: 1 });
    assert.match(ui.doc.querySelector('.ask-user-record-note').textContent, /Question timed out/);

    await ui.show({
      ...base,
      items: [askUserMulti('c-timeout', 'User did not answer in time. Proceed with your best judgment.')],
      toolApproval: null,
      toolApprovalResult: { id: 'ap-timeout', approved: false, device: '', expired: true },
    });
    const real = recordShape(ui.doc);
    assert.deepEqual(held, real);
    assert.match(ui.doc.querySelector('.ask-user-record-note').textContent, /Question timed out/);
  } finally {
    await ui.done();
  }
});

test('ask_user ended by Stop keeps one height and one note across busy true, busy false, and the real record', async () => {
  decisions.length = 0;
  for (const [label, approvalResult, expectedNote] of [
    ['interrupted approval result', { id: 'ap-stop-int', approved: false, device: '', interrupted: true }, /Cancelled/],
    ['no approval result yet', null, /Question closed/],
  ]) {
    const id = approvalResult?.id ?? 'ap-stop-null';
    const callId = `c-${id}`;
    const approval = { id, kind: 'question', toolCallId: callId, args: { questions: twoQuestions } };
    const ui = await mountRows({ sessionId: `s-${id}`, busy: true, items: [askUserMulti(callId, null)], toolApproval: approval });
    const surfaceCount = () => ui.doc.querySelectorAll('.question-card, .ask-user-record').length;
    try {
      assert.equal(ui.doc.querySelectorAll('.question-card').length, 1, label);

      // Stop while busy is still true: held card already has one line per question + note.
      await ui.show({
        sessionId: `s-${id}`,
        busy: true,
        items: [askUserMulti(callId, null)],
        toolApproval: null,
        toolApprovalResult: approvalResult,
      });
      const heldWhileBusy = recordShape(ui.doc);
      const noteWhileBusy = ui.doc.querySelector('.ask-user-record-note')?.textContent ?? '';
      assert.deepEqual(heldWhileBusy, { bands: 4, heads: 1, questions: 2, notes: 1 }, `${label} while busy`);
      assert.match(noteWhileBusy, expectedNote, `${label} note while busy`);
      assert.equal(ui.doc.querySelectorAll('.tool-activity').length, 0, `${label} no raw tool row flash`);
      assert.equal(surfaceCount(), 1, label);

      // Busy clears: neither height nor note changes.
      await ui.show({
        sessionId: `s-${id}`,
        busy: false,
        items: [askUserMulti(callId, null)],
        toolApproval: null,
        toolApprovalResult: approvalResult,
      });
      const heldAfterBusy = recordShape(ui.doc);
      const noteAfterBusy = ui.doc.querySelector('.ask-user-record-note')?.textContent ?? '';
      assert.deepEqual(heldAfterBusy, heldWhileBusy, `${label} unchanged when busy clears`);
      assert.equal(noteAfterBusy, noteWhileBusy, `${label} note must not depend on busy`);

      // Interruption tool result lands: exact same line count.
      await ui.show({
        sessionId: `s-${id}`,
        busy: false,
        items: [askUserMulti(callId, 'Error: Request aborted')],
        toolApproval: null,
        toolApprovalResult: approvalResult,
      });
      const real = recordShape(ui.doc);
      assert.deepEqual(heldWhileBusy, real, `${label} matches real record while busy`);
      assert.deepEqual(heldAfterBusy, real, `${label} matches real record after busy`);
      assert.equal(surfaceCount(), 1, label);
    } finally {
      await ui.done();
    }
  }
});

test('when snapshot drops toolApproval before local resolveToolApprovalForSession returns, own answer is never labelled another device', async () => {
  decisions.length = 0;
  const origResolve = dom.window.mixdogDesktop.resolveToolApprovalForSession;
  const origViewer = dom.window.mixdogDesktop.viewerDevice;
  let finishResolve;
  dom.window.mixdogDesktop.viewerDevice = async () => 'DESKTOP-7';
  dom.window.mixdogDesktop.resolveToolApprovalForSession = (_session, _id, decision) => {
    decisions.push(decision);
    return new Promise((resolve) => {
      finishResolve = resolve;
    });
  };
  const approval = { id: 'ap-race', kind: 'question', toolCallId: 'c-race', args: { questions: twoQuestions } };
  const base = { sessionId: 's-race', busy: true };
  const ui = await mountRows({ ...base, items: [askUserMulti('c-race', null)], toolApproval: approval });
  try {
    await clickFirstOption(ui);
    await clickPrimary(ui);
    await clickPrimary(ui);
    assert.equal(decisions.length, 1);

    // Core pushes serverRequest/resolved + thread/approvals/updated BEFORE the RPC reply settles.
    await ui.show({
      ...base,
      items: [askUserMulti('c-race', null)],
      toolApproval: null,
      toolApprovalResult: { id: 'ap-race', approved: true, device: 'DESKTOP-7' },
    });
    const heldInFlight = recordShape(ui.doc);
    assert.deepEqual(heldInFlight, { bands: 3, heads: 1, questions: 2, notes: 0 });
    assert.doesNotMatch(
      ui.doc.querySelector('.ask-user-record').textContent,
      /Resolved on another device/,
      'own in-flight answer must never be labelled another device'
    );
    assert.deepEqual(recordChips(ui.doc), ['A']);

    // RPC reply now returns true.
    await act(async () => {
      finishResolve(true);
    });
    const heldAfterAck = recordShape(ui.doc);
    assert.deepEqual(heldAfterAck, heldInFlight);
    assert.doesNotMatch(ui.doc.querySelector('.ask-user-record').textContent, /Resolved on another device/);

    // Real tool result arrives.
    await ui.show({
      ...base,
      items: [
        askUserMulti(
          'c-race',
          'User has answered your questions: "Which?"="A"; "Where?"=(no answer). You can now continue with these answers in mind.'
        ),
      ],
      toolApproval: null,
      toolApprovalResult: { id: 'ap-race', approved: true, device: 'DESKTOP-7' },
    });
    const real = recordShape(ui.doc);
    assert.deepEqual(heldInFlight, real);
    assert.deepEqual(heldAfterAck, real);

    // Lost race: another device wins with a reply-only answer while this device's resolve is in flight.
    decisions.length = 0;
    const approval2 = { id: 'ap-race-lost', kind: 'question', toolCallId: 'c-race-lost', args: { questions: threeQuestions } };
    await ui.show({ ...base, items: [askUserThree('c-race-lost', null)], toolApproval: approval2 });
    await clickFirstOption(ui);
    await clickPrimary(ui);
    await clickPrimary(ui);
    await clickPrimary(ui);
    await ui.show({
      ...base,
      items: [askUserThree('c-race-lost', null)],
      toolApproval: null,
      toolApprovalResult: {
        id: 'ap-race-lost',
        approved: true,
        device: 'Pixel 9',
        at: 50,
        answers: [null, null, null],
        reply: 'phone won',
      },
    });
    const heldLost = recordRows(ui.doc);
    assert.equal(heldLost.bands, 2);
    assert.equal(heldLost.rows.length, 1);
    assert.equal(heldLost.rows[0].isReply, true);
    assert.equal(heldLost.rows[0].typed, 'phone won');
    assert.match(ui.doc.querySelector('.ask-user-record').textContent, /Resolved on another device · from Pixel 9/);
    await act(async () => {
      finishResolve(false);
    });
    assert.deepEqual(recordRows(ui.doc), heldLost);
    await ui.show({
      ...base,
      items: [
        askUserThree(
          'c-race-lost',
          'User replied in chat: "phone won". You can now continue with these answers in mind.'
        ),
      ],
      toolApproval: null,
      toolApprovalResult: {
        id: 'ap-race-lost',
        approved: true,
        device: 'Pixel 9',
        at: 50,
        answers: [null, null, null],
        reply: 'phone won',
      },
    });
    assert.deepEqual(heldLost, recordRows(ui.doc), 'lost-race held card matches winning reply-only real record row for row');
  } finally {
    dom.window.mixdogDesktop.resolveToolApprovalForSession = origResolve;
    if (origViewer === undefined) delete dom.window.mixdogDesktop.viewerDevice;
    else dom.window.mixdogDesktop.viewerDevice = origViewer;
    await ui.done();
  }
});
