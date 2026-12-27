import assert from 'node:assert/strict';
import test, { beforeEach } from 'node:test';
import { preloadSyncMarkdownParser } from './markdown-worker-client.ts';
import { installTestDom } from './test-support/test-dom.mjs';

// A message's "More actions" menu: its place among the actions, which items a message gets, and what each does.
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
globalThis.CSS ??= { escape: (value) => value };

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { TranscriptRow } = await import('./transcript-row.tsx');
const { MessageUndoProvider } = await import('./message-undo.tsx');
const { stashedComposerDraft, takeStashedComposerAttachments } = await import('./composer-draft.ts');
const { OPEN_IMPORTED_SESSION_EVENT } = await import('./import-conversation-events.ts');
const { resetReplyQuotes } = await import('./reply-quotes.ts');
const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');
await preloadSyncMarkdownParser();

const AT = new Date(2026, 9, 19, 13, 36).getTime();
const stored = (item) => setHistoryPositions(item, `pos-${item.id}`, `pos-${item.id}`);
const prompt = () => stored({ kind: 'user', id: 'm1', text: 'Fix the chart colours', at: AT });
const row = (item, props = {}) => React.createElement(TranscriptRow, { item, showTime: true, ...props });
const entry = (id) => document.querySelector(`[data-action-id="${id}"]`);
const openMenu = (element) => act(async () => element.querySelector('button[aria-label="More actions"]').click());

beforeEach(() => {
  resetReplyQuotes();
  window.mixdogDesktop = {
    previewUndo: async () => ({}),
    undoToPoint: async () => ({}),
    inheritSession: async () => ({ sessionId: 'heir', snapshot: null }),
  };
});

async function mounted(t, child, { sessionId = 'sess_menu', enabled = true } = {}) {
  const element = document.createElement('div');
  document.body.append(element);
  const root = createRoot(element);
  t.after(async () => {
    await act(async () => root.unmount());
    element.remove();
  });
  const render = () =>
    act(async () => root.render(React.createElement(MessageUndoProvider, { enabled, steer: null, sessionId }, child)));
  await render();
  return Object.assign(element, { render });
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
  const element = await mounted(t, row(prompt()), { sessionId: 'source' });
  assert.equal(entry('fork'), null, 'no fork button of its own on the message');
  await openMenu(element);
  assert.equal(entry('fork').textContent, 'Fork from here');
  await act(async () => entry('fork').click());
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
