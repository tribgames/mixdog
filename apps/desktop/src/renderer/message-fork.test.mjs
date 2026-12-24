import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

// Forking from a message: the action sits in the message's "More actions" menu and asks for the point it was opened on.
const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true, url: 'http://localhost/' },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver', 'Event', 'CustomEvent'],
  globals: {
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  },
});
test.after(() => restore());
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { TranscriptRow } = await import('./transcript-row.tsx');
const { MessageUndoProvider, useSessionUndo } = await import('./message-undo.tsx');
const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');

const entry = () => document.querySelector('[data-action-id="fork"]');
const prompt = () => setHistoryPositions({ kind: 'user', id: 'm1', text: 'Fix the chart colours' }, 'pos-m1', 'pos-m1');

async function mounted(t, sessionId, ...children) {
  const element = document.createElement('div');
  document.body.append(element);
  const root = createRoot(element);
  t.after(async () => {
    await act(async () => root.unmount());
    element.remove();
  });
  await act(async () =>
    root.render(React.createElement(MessageUndoProvider, { enabled: true, steer: null, sessionId }, ...children))
  );
  return element;
}

async function openMenu(element) {
  await act(async () => element.querySelector('button[aria-label="More actions"]').click());
}

test('a prompt offers the fork in its More actions menu and forks ahead of itself', async (t) => {
  const asked = [];
  window.mixdogDesktop = {
    inheritSession: async (...args) => {
      asked.push(args);
      return { sessionId: 'heir', snapshot: null };
    },
  };
  const element = await mounted(t, 'source', React.createElement(TranscriptRow, { item: prompt() }));
  assert.equal(entry(), null, 'no fork button of its own on the message');
  await openMenu(element);
  assert.equal(entry().textContent, 'Fork from here');
  await act(async () => entry().click());
  assert.deepEqual(asked, [['source', null, { beforePosition: 'pos-m1' }]]);
});

test('a reply that ends its turn forks through itself', async (t) => {
  const asked = [];
  window.mixdogDesktop = {
    inheritSession: async (...args) => {
      asked.push(args);
      return { sessionId: 'heir', snapshot: null };
    },
  };
  const item = setHistoryPositions({ kind: 'assistant', id: 'a1', text: 'Fixed.' }, 'pos-a1', 'pos-a1');
  const completion = { kind: 'turndone', id: 'd1', status: 'complete', elapsedMs: 1_000 };
  const element = await mounted(t, 'reply-source', React.createElement(TranscriptRow, { item, completion }));
  await openMenu(element);
  await act(async () => entry().click());
  assert.deepEqual(asked, [['reply-source', null, { throughPosition: 'pos-a1' }]]);
});

test('a failed fork’s error goes when the next fork is asked for', async (t) => {
  const replies = [];
  window.mixdogDesktop = {
    inheritSession: () => new Promise((resolve, reject) => replies.push({ resolve, reject })),
  };
  function Failure() {
    return React.createElement('output', null, useSessionUndo('failing').failure?.line);
  }
  const element = await mounted(
    t,
    'failing',
    React.createElement(TranscriptRow, { item: prompt() }),
    React.createElement(Failure)
  );
  const fork = async () => {
    await openMenu(element);
    await act(async () => entry().click());
  };
  const shown = () => element.querySelector('output').textContent;
  await fork();
  await act(async () => replies[0].reject(new Error('disk full')));
  assert.equal(shown(), 'Could not fork from this message. disk full');
  await fork();
  assert.equal(shown(), '', 'cleared while the next fork runs');
  await act(async () => replies[1].resolve({ sessionId: 'heir', snapshot: null }));
  assert.equal(shown(), '');
});
