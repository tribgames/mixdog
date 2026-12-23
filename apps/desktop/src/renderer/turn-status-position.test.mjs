import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { projectSettledTranscriptRows } from './transcript-rows.ts';
import { transcriptRowNode } from './conversation-support.tsx';
import { TranscriptResponseFooter, TranscriptRow } from './transcript-row.tsx';
import { withSessionWork, workOf } from './test-support/session-work.mjs';
import { mountTranscriptPane } from './test-support/transcript-pane.mjs';

const complete = { kind: 'turndone', id: 'd1', status: 'complete' };
const reply = { kind: 'assistant', id: 'a1', text: 'done' };

function project(items) {
  let turn = '';
  const turnKeys = items.map((item) => {
    if (item.kind === 'user') turn = `turn:${item.id}`;
    return turn;
  });
  return projectSettledTranscriptRows({ sessionKey: 's', items, turnKeys, failedTurns: new Set() }).rows;
}

function rowChildren(row, extra = {}) {
  const node = transcriptRowNode(row, {
    disclosureScope: 's',
    optimisticActivityStartedAt: 0,
    readOnly: false,
    renderAssistantRow: (props) => ({ assistantProps: props }),
    retryDisabled: false,
    settledItems: [],
    settledTurnKeys: [],
    snapshot: { sessionId: 's' },
    onRetryTurn() {},
    onOpenSettings() {},
    ...extra,
  });
  return node;
}

test('a reply with a changed-files card shows the turn’s end line under the card, not in the message', async (t) => {
  const view = await mountTranscriptPane(t);
  await view.render({
    items: [
      { kind: 'user', id: 'u1', text: 'one', checkpointId: 'cp-1' },
      {
        kind: 'tool',
        id: 'w1',
        name: 'write',
        args: { path: 'src/a.ts', content: 'a\n' },
        result: 'ok',
        status: 'done',
      },
      reply,
      { ...complete, checkpointId: 'cp-1', finalAssistantId: 'a1' },
    ],
    busy: false,
  });
  const row = view.document.querySelector('[data-row-key="s1:a1"]');
  const card = row.querySelector('.turn-changes-card');
  const footer = row.querySelector('.response-footer-trailing');
  assert.ok(card, 'the card is shown');
  assert.ok(footer?.querySelector('.turn-status'), 'the end line is shown');
  assert.ok(card.compareDocumentPosition(footer) & view.dom.window.Node.DOCUMENT_POSITION_FOLLOWING, 'under the card');
  assert.equal(row.querySelector('article.message .response-footer'), null, 'not in the message');
});

test('a row without cards keeps its footer inside the message', async (t) => {
  const { root, document } = mount(t);
  const row = project([reply, complete]).find((candidate) => candidate._tag === 'AssistantPart');
  assert.equal(row.turnChanges, undefined);
  const node = rowChildren(row, { renderAssistantRow: (props) => React.createElement(TranscriptRow, props) });
  await act(async () => root.render(node));
  assert.ok(document.querySelector('article.message .response-footer'), 'the end line is in the message');
  assert.equal(document.querySelector('.response-footer .turn-status'), null, 'no "Worked for" without tool work');
  assert.equal(document.querySelector('.response-footer-trailing'), null, 'no trailing footer');
});

const endedAt = Date.UTC(2026, 0, 1, 9, 30);
const shell = { kind: 'tool', id: 't1', name: 'shell', args: { command: 'ls' }, result: 'ok', status: 'done' };

/** The response footer the turn's closing reply is drawn with. */
async function endFooter(root, document, items) {
  const row = project(items).find((candidate) => candidate.completion);
  const node = rowChildren(row, { renderAssistantRow: (props) => React.createElement(TranscriptRow, props) });
  await act(async () => root.render(node));
  return document.querySelector('.response-footer');
}

test('a turn without tool work ends with its time and copy but no "Worked for"; a tool turn keeps it', async (t) => {
  const { root, document } = mount(t);
  const turn = (work) => [
    { kind: 'user', id: 'u1', text: 'go' },
    ...work,
    { kind: 'assistant', id: 'a1', text: 'done' },
    { kind: 'turndone', id: 'd1', status: 'complete', elapsedMs: 3_000, at: endedAt },
  ];
  const plain = await endFooter(root, document, turn([]));
  assert.equal(plain.querySelector('.turn-status'), null, 'no "Worked for"');
  assert.ok(plain.querySelector('.response-time'), 'the end time stays');
  assert.ok(plain.querySelector('.response-copy'), 'Copy response stays');
  assert.equal(plain.firstElementChild, plain.querySelector('.response-time'), 'the time leads the row');
  const worked = await endFooter(root, document, turn([shell]));
  assert.match(worked.querySelector('.turn-status')?.textContent ?? '', /Worked for/);
  assert.ok(worked.querySelector('.response-time'));
  assert.ok(worked.querySelector('.response-copy'));
});

test('a turn steered after its tool calls keeps "Worked for" on the reply after the steer', async (t) => {
  const { root, document } = mount(t);
  const end = (toolCount) => ({
    kind: 'turndone',
    id: 'd1',
    status: 'complete',
    toolCount,
    elapsedMs: 3_000,
    at: endedAt,
  });
  const steered = (toolCount) => [
    { kind: 'user', id: 'u1', text: 'go' },
    shell,
    { kind: 'user', id: 'u2', text: 'use the other file', steered: true },
    { kind: 'assistant', id: 'a2', text: 'done' },
    end(toolCount),
  ];
  const footer = await endFooter(root, document, steered(1));
  assert.match(footer.querySelector('.turn-status')?.textContent ?? '', /Worked for/);
  const plain = await endFooter(root, document, [
    { kind: 'user', id: 'u1', text: 'hi' },
    { kind: 'assistant', id: 'a2', text: 'hello' },
    end(0),
  ]);
  assert.equal(plain.querySelector('.turn-status'), null, 'a run that showed no card reads none');
});

test('a history page that starts after a turn\'s tool calls keeps "Worked for" on its reply', async (t) => {
  const { root, document } = mount(t);
  const footer = await endFooter(root, document, [
    { kind: 'assistant', id: 'a1', text: 'done' },
    { kind: 'turndone', id: 'd1', status: 'complete', toolCount: 2, elapsedMs: 3_000, at: endedAt },
  ]);
  assert.match(footer.querySelector('.turn-status')?.textContent ?? '', /Worked for/);
});

function mount(t) {
  const { dom, root } = installTestDom(t, {
    html: '<!doctype html><div id="root"></div>',
    jsdom: { pretendToBeVisual: true },
    expose: ['HTMLElement', 'Element', 'Node', 'CustomEvent', 'MutationObserver', 'navigator'],
    rootId: 'root',
  });
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  dom.window.mixdogDesktop = {};
  return { root, document: dom.window.document };
}

const splitTurn = (prompt) => [
  { kind: 'user', id: 'u0', text: 'before' },
  { kind: 'assistant', id: 'a0', text: 'Earlier turn.' },
  { kind: 'turndone', id: 'd0', status: 'complete' },
  prompt,
  { kind: 'assistant', id: 'a1', text: 'First part.' },
  { kind: 'tool', id: 't1', name: 'read', args: { path: 'a.ts' }, result: 'TOOL OUTPUT', completedAt: 1 },
  { kind: 'assistant', id: 'a2', text: 'Second part.' },
  { kind: 'turndone', id: 'd1', status: 'complete' },
];

function recordClipboard(document) {
  const writes = [];
  Object.defineProperty(document.defaultView.navigator, 'clipboard', {
    configurable: true,
    value: { writeText: async (value) => void writes.push(value) },
  });
  return writes;
}

test('the in-message footer copies every reply of a text, tool, text turn', async (t) => {
  const { root, document } = mount(t);
  const writes = recordClipboard(document);
  const row = project(splitTurn({ kind: 'user', id: 'u1', text: 'go' })).findLast((candidate) => candidate.completion);
  let assistant;
  // Agent chat keeps the footer inside the message even with a changed-files card.
  rowChildren(row, {
    quietTools: true,
    renderAssistantRow: (props) => (assistant = React.createElement(TranscriptRow, props)),
  });
  await act(async () => root.render(assistant));
  const copy = document.querySelectorAll('article.message footer .response-copy');
  assert.equal(copy.length, 1);
  await act(async () => copy[0].click());
  assert.deepEqual(writes, ['First part.\n\nSecond part.']);
});

test('the trailing footer copies every reply of a text, tool, text turn', async (t) => {
  const { root, document } = mount(t);
  const writes = recordClipboard(document);
  const row = project(splitTurn({ kind: 'user', id: 'u1', text: 'go', checkpointId: 'cp-1' })).findLast(
    (candidate) => candidate.completion
  );
  // The row as it is drawn: its reply, and the turn's end line under the turn's cards.
  const node = rowChildren(row, {
    renderAssistantRow: (props) => React.createElement(TranscriptRow, props),
    turnCards: { cards: null, placed: false },
  });
  await act(async () => root.render(node));
  await act(async () => document.querySelector('.response-footer-trailing .response-copy').click());
  assert.deepEqual(writes, ['First part.\n\nSecond part.']);
});

test('the trailing footer swaps waiting, complete, waiting in one DOM node', async (t) => {
  const { root, document } = mount(t);
  const footer = (work) =>
    withSessionWork(
      complete,
      workOf(work),
      React.createElement(TranscriptResponseFooter, { trailing: true, item: reply, completion: complete })
    );
  await act(async () => root.render(footer({ shell: 1 })));
  const node = document.querySelector('.response-footer-trailing');
  assert.ok(node);
  const waiting = node.querySelector('.turn-status')?.textContent;
  await act(async () => root.render(footer({})));
  assert.equal(document.querySelector('.response-footer-trailing'), node);
  assert.notEqual(node.querySelector('.turn-status')?.textContent, waiting);
  await act(async () => root.render(footer({ agent: 2 })));
  assert.equal(document.querySelector('.response-footer-trailing'), node);
  assert.equal(node.querySelectorAll('.turn-status').length, 1);
  assert.ok(node.querySelector('.message-actions'));
});

test('footerAfterCards leaves the footer out of the message; default keeps it in', async (t) => {
  const { root, document } = mount(t);
  const row = (footerAfterCards) =>
    React.createElement(TranscriptRow, { item: reply, completion: complete, footerAfterCards });
  await act(async () => root.render(row(false)));
  assert.ok(document.querySelector('article.message .response-footer'));
  await act(async () => root.render(row(true)));
  assert.equal(document.querySelector('.response-footer'), null);
});
