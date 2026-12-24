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
const { stashedComposerDraft, takeStashedComposerAttachments } = await import('./composer-draft.ts');
const { publishAgentModeSessions } = await import('./agent-chat-mode.ts');
const { OPEN_IMPORTED_SESSION_EVENT } = await import('./import-conversation-events.ts');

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

/** What the core answers for a prompt sent with a picture and a pasted block. */
const restoredPrompt = {
  text: 'Fix the chart colours [Image #1] [Pasted text #2]',
  pastedImages: { 1: { id: 1, type: 'image', mediaType: 'image/png', content: 'AAAA', order: 0 } },
  pastedTexts: { 2: { id: 2, text: 'red, green' } },
};

test('a prompt offers the fork in its More actions menu, forks ahead of itself and goes to the new composer whole', async (t) => {
  const asked = [];
  window.mixdogDesktop = {
    inheritSession: async (...args) => {
      asked.push(args);
      return { sessionId: 'heir', snapshot: null, restoredPrompt };
    },
  };
  const opened = [];
  const onOpen = (event) => opened.push([event.detail.sessionId, stashedComposerDraft('heir')]);
  window.addEventListener(OPEN_IMPORTED_SESSION_EVENT, onOpen);
  t.after(() => window.removeEventListener(OPEN_IMPORTED_SESSION_EVENT, onOpen));
  const element = await mounted(t, 'source', React.createElement(TranscriptRow, { item: prompt() }));
  assert.equal(entry(), null, 'no fork button of its own on the message');
  await openMenu(element);
  assert.equal(entry().textContent, 'Fork from here');
  await act(async () => entry().click());
  assert.deepEqual(asked, [['source', null, { beforePosition: 'pos-m1' }]]);
  assert.deepEqual(opened, [['heir', 'Fix the chart colours']], 'the prompt waits before the session opens');
  assert.deepEqual(
    takeStashedComposerAttachments('heir').map(({ kind, data }) => [kind, data]),
    [
      ['image', 'AAAA'],
      ['text', 'red, green'],
    ]
  );
});

test('a prompt the reader did not write is not put in the composer', async (t) => {
  window.mixdogDesktop = {
    inheritSession: async () => ({ sessionId: 'heir-of-routine', snapshot: null, restoredPrompt }),
  };
  const item = { ...prompt(), routineTrigger: { id: 'r1' } };
  setHistoryPositions(item, 'pos-r1', 'pos-r1');
  const element = await mounted(t, 'routine-source', React.createElement(TranscriptRow, { item }));
  await openMenu(element);
  await act(async () => entry().click());
  assert.equal(stashedComposerDraft('heir-of-routine'), '');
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

test('a bot’s chat, which is its only one, offers no fork', async (t) => {
  window.mixdogDesktop = { inheritSession: async () => assert.fail('forked') };
  publishAgentModeSessions([{ id: 'sess_run', sessionMode: 'agent' }]);
  t.after(() => publishAgentModeSessions([]));
  const item = setHistoryPositions({ kind: 'assistant', id: 'a1', text: 'Fixed.' }, 'pos-a1', 'pos-a1');
  const completion = { kind: 'turndone', id: 'd1', status: 'complete', elapsedMs: 1_000 };
  const rows = () => [
    React.createElement(TranscriptRow, { key: 'prompt', item: prompt() }),
    React.createElement(TranscriptRow, { key: 'reply', item, completion }),
  ];
  const menus = (element) => element.querySelectorAll('button[aria-label="More actions"]').length;
  assert.equal(menus(await mounted(t, 'sess_task', ...rows())), 2);
  for (const chat of ['sess_home_lead', 'sess_room_room01', 'sess_run']) {
    const element = await mounted(t, chat, ...rows());
    assert.equal(menus(element), 1, `${chat}: the reply’s alone`);
    await openMenu(element);
    assert.ok(document.querySelector('[data-action-id="quote"]'), chat);
    assert.equal(entry(), null, chat);
    await openMenu(element);
  }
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
