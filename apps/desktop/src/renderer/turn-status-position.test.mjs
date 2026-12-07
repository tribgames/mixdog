import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { projectSettledTranscriptRows } from './transcript-rows.ts';
import { transcriptRowNode } from './conversation-support.tsx';
import { TranscriptResponseFooter, TranscriptRow } from './transcript-row.tsx';
import { PreviewedTurnChangesCard } from './transcript-visualize-card.tsx';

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

test('a row with a changed-files card puts the response footer after the card', () => {
  const row = project([{ kind: 'user', id: 'u1', text: 'one', checkpointId: 'cp-1' }, reply, complete]).find(
    (candidate) => candidate.turnChanges
  );
  const children = rowChildren(row, { turnCards: { cards: 'VISUALIZE', placed: false } }).props.children;
  const changesAt = children.findIndex((child) => child?.type === PreviewedTurnChangesCard);
  assert.ok(changesAt > 0);
  assert.equal(children.at(-1)?.type, TranscriptResponseFooter);
  assert.equal(children.length - 1, changesAt + 1);
  assert.equal(children[0].assistantProps.footerAfterCards, true);
});

test('a row without cards keeps its footer inside the message', () => {
  const row = project([reply, complete]).find((candidate) => candidate._tag === 'AssistantPart');
  assert.equal(row.turnChanges, undefined);
  const node = rowChildren(row);
  assert.deepEqual(Object.keys(node), ['assistantProps']);
  assert.equal(node.assistantProps.footerAfterCards, undefined);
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
  const footer = rowChildren(row, { turnCards: { cards: 'VISUALIZE', placed: false } }).props.children.at(-1);
  assert.equal(footer.type, TranscriptResponseFooter);
  await act(async () => root.render(footer));
  await act(async () => document.querySelector('.response-footer-trailing .response-copy').click());
  assert.deepEqual(writes, ['First part.\n\nSecond part.']);
});

test('the trailing footer swaps waiting, complete, waiting in one DOM node', async (t) => {
  const { root, document } = mount(t);
  const footer = (backgroundWork) =>
    React.createElement(TranscriptResponseFooter, {
      trailing: true,
      item: reply,
      completion: complete,
      backgroundWork,
    });
  await act(async () => root.render(footer({ shell: 1, agent: 0 })));
  const node = document.querySelector('.response-footer-trailing');
  assert.ok(node);
  const waiting = node.querySelector('.turn-status')?.textContent;
  await act(async () => root.render(footer(undefined)));
  assert.equal(document.querySelector('.response-footer-trailing'), node);
  assert.notEqual(node.querySelector('.turn-status')?.textContent, waiting);
  await act(async () => root.render(footer({ shell: 0, agent: 2 })));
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
