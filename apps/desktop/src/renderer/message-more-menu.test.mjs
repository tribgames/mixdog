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
const { MessageUndoProvider, useSessionUndo } = await import('./message-undo.tsx');
const { stashedComposerDraft, takeStashedComposerAttachments } = await import('./composer-draft.ts');
const { publishAgentModeSessions } = await import('./agent-chat-mode.ts');
const { OPEN_IMPORTED_SESSION_EVENT } = await import('./import-conversation-events.ts');
const { DESKTOP_TOAST_EVENT } = await import('./desktop-toasts.tsx');
const { ReplyQuoteBlocks } = await import('./ReplyQuoteBlocks.tsx');
const {
  addReplyQuote,
  consumeReplyQuotes,
  draftWithReplyQuotes,
  MAX_REPLY_QUOTES,
  removeReplyQuote,
  replyQuotesFor,
  resetReplyQuotes,
  restoreReplyQuotes,
} = await import('./reply-quotes.ts');
const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');
await preloadSyncMarkdownParser();

const AT = new Date(2026, 9, 19, 13, 36).getTime();
const TURN = '먼저 **확인**했습니다.\n\n- [문서](https://example.com)';
const completion = { kind: 'turndone', id: 'd1', status: 'complete', elapsedMs: 1_000, at: AT };
const stored = (item) => setHistoryPositions(item, `pos-${item.id}`, `pos-${item.id}`);
const prompt = () => stored({ kind: 'user', id: 'm1', text: 'Fix the chart colours', at: AT });
const reply = (over = {}) => ({ kind: 'assistant', id: 'a1', text: '- [문서](https://example.com)', at: AT, ...over });
const row = (item, props = {}) => React.createElement(TranscriptRow, { item, showTime: true, ...props });
const replyRow = (item = stored(reply())) => row(item, { completion, responseCopyText: TURN });

const labels = (scope) => [...scope.querySelectorAll('button')].map((button) => button.getAttribute('aria-label'));
const menuLabels = () => [...document.querySelectorAll('[role="menuitem"]')].map((item) => item.textContent);
const entry = (id) => document.querySelector(`[data-action-id="${id}"]`);
const choose = (id) => act(async () => entry(id).click());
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

test('a prompt’s foot reads copy, undo, ⋯, time; its menu only forks', async (t) => {
  const element = await mounted(t, row(prompt()));
  const foot = element.querySelector('.message-user-foot');
  assert.deepEqual(labels(foot), ['Copy message', 'Undo', 'More actions']);
  assert.equal(foot.lastElementChild, foot.querySelector('.message-time'));
  await openMenu(element);
  assert.deepEqual(menuLabels(), ['Fork from here']);
});

test('without the undo the ⋯ still ends a prompt’s buttons', async (t) => {
  delete window.mixdogDesktop.previewUndo;
  const element = await mounted(t, row(prompt()));
  assert.deepEqual(labels(element.querySelector('.message-user-foot')), ['Copy message', 'More actions']);
});

test('a reply’s ⋯ ends its footer and lists fork, quote, copy without formatting', async (t) => {
  const element = await mounted(t, replyRow());
  assert.deepEqual(labels(element.querySelector('.response-footer')), ['Copy response', 'More actions']);
  await openMenu(element);
  assert.deepEqual(menuLabels(), ['Fork from here', 'Quote', 'Copy without formatting']);
});

test('each item stands on its own: a reply no fork can end at is quoted and copied, a view with no composer only copies', async (t) => {
  const unstored = await mounted(t, replyRow(reply()));
  await openMenu(unstored);
  assert.deepEqual(menuLabels(), ['Quote', 'Copy without formatting']);
  await choose('copy-plain');
  const readOnly = await mounted(t, replyRow(), { enabled: false });
  await openMenu(readOnly);
  assert.deepEqual(menuLabels(), ['Copy without formatting']);
});

test('a streaming, unfinished or empty reply has no menu', async (t) => {
  for (const child of [
    row(stored(reply({ streaming: true })), { completion }),
    row(stored(reply())),
    row(stored(reply({ text: ' \n' })), { completion }),
  ]) {
    assert.equal((await mounted(t, child)).querySelector('button[aria-label="More actions"]'), null);
  }
});

test('Quote holds the turn’s reply text as a selected passage is held, and goes on in that session’s composer', async (t) => {
  const composer = document.createElement('div');
  composer.innerHTML = ['sess_other', 'sess_menu']
    .map((id) => `<form class="composer" data-composer-session-id="${id}"><textarea id="${id}"></textarea></form>`)
    .join('');
  document.body.append(composer);
  t.after(() => composer.remove());
  const element = await mounted(t, replyRow());
  await openMenu(element);
  await choose('quote');
  const [held, ...more] = replyQuotesFor('sess_menu');
  assert.deepEqual(more, []);
  resetReplyQuotes();
  addReplyQuote('sess_menu', TURN);
  assert.deepEqual([held], replyQuotesFor('sess_menu'), 'what the selection path holds for the same text');
  assert.equal(document.activeElement.id, 'sess_menu');
  assert.deepEqual(menuLabels(), [], 'the menu closed');

  document.activeElement.blur();
  document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  t.after(() => document.documentElement.removeAttribute('data-mixdog-mobile-tabs'));
  resetReplyQuotes();
  await openMenu(element);
  await choose('quote');
  assert.equal(replyQuotesFor('sess_menu').length, 1);
  assert.equal(document.activeElement, document.body, 'a phone’s keyboard stays down, as after a quoted selection');
});

test('a quoted reply’s card reads as plain words while its Markdown is sent; a quoted selection shows as picked', async (t) => {
  const element = await mounted(
    t,
    React.createElement(
      React.Fragment,
      null,
      replyRow(),
      React.createElement(ReplyQuoteBlocks, { sessionId: 'sess_menu' })
    )
  );
  const cards = () =>
    [...element.querySelectorAll('.composer-quote blockquote')].map((card) => {
      assert.equal(card.title, card.textContent);
      return card.textContent;
    });
  const words = '먼저 확인했습니다.\n• 문서 (https://example.com)';
  await act(async () => void addReplyQuote('sess_menu', '고른 **글**'));
  await openMenu(element);
  await choose('quote');
  assert.deepEqual(cards(), ['고른 **글**', words]);
  const sent = replyQuotesFor('sess_menu');
  assert.equal(
    draftWithReplyQuotes(sent, '왜?'),
    '> 고른 **글**\n\n> 먼저 **확인**했습니다.\n> - [문서](https://example.com)\n\n왜?'
  );
  await act(async () => consumeReplyQuotes('sess_menu', sent));
  assert.deepEqual(cards(), []);
  await act(async () => void addReplyQuote('sess_menu', '뒤'));
  await act(async () => restoreReplyQuotes('sess_menu', sent));
  assert.deepEqual(cards(), ['고른 **글**', words, '뒤'], 'a message not sent gives its cards back as they were');
  await act(async () => removeReplyQuote('sess_menu', 0));
  assert.deepEqual(cards(), [words, '뒤']);
});

test('at the quote limit the item is off and nothing is cut; it comes back as a quote goes', async (t) => {
  const element = await mounted(t, replyRow());
  await act(async () => {
    for (let index = 0; index < MAX_REPLY_QUOTES; index += 1) addReplyQuote('sess_menu', `q${index}`);
  });
  const full = replyQuotesFor('sess_menu');
  await openMenu(element);
  assert.equal(entry('quote').disabled, true);
  await choose('quote');
  assert.equal(replyQuotesFor('sess_menu'), full);
  await act(async () => removeReplyQuote('sess_menu', 0));
  assert.equal(entry('quote').disabled, false);
  await choose('quote');
  assert.equal(replyQuotesFor('sess_menu').length, MAX_REPLY_QUOTES);
});

test('Copy without formatting writes the same text plain, as text alone, and says so', async (t) => {
  const writes = [];
  let refuse = false;
  Object.defineProperty(window.navigator, 'clipboard', {
    configurable: true,
    value: {
      write: () => assert.fail('a rich write'),
      writeText: async (text) => {
        if (refuse) throw new Error('denied');
        writes.push(text);
      },
    },
  });
  const toasts = [];
  const onToast = (event) => toasts.push([event.detail.tone, event.detail.text]);
  window.addEventListener(DESKTOP_TOAST_EVENT, onToast);
  t.after(() => window.removeEventListener(DESKTOP_TOAST_EVENT, onToast));
  const element = await mounted(t, replyRow());
  await openMenu(element);
  await choose('copy-plain');
  assert.deepEqual(writes, ['먼저 확인했습니다.\n\n• 문서 (https://example.com)']);
  assert.deepEqual(toasts, [['success', 'Copied']]);
  refuse = true;
  await openMenu(element);
  await choose('copy-plain');
  assert.deepEqual(toasts.at(-1), ['error', 'Copy failed']);
});

test('a reply’s row is not drawn again as its pane renders or a quote short of the limit comes', async (t) => {
  let drawn = 0;
  const child = React.createElement(React.Profiler, { id: 'row', onRender: () => (drawn += 1) }, replyRow());
  const element = await mounted(t, child);
  drawn = 0;
  await element.render();
  await act(async () => void addReplyQuote('sess_menu', 'one'));
  assert.equal(drawn, 0);
});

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

test('a prompt the reader did not write is not put in the composer', async (t) => {
  window.mixdogDesktop = {
    inheritSession: async () => ({ sessionId: 'heir-of-routine', snapshot: null, restoredPrompt }),
  };
  const item = { ...prompt(), routineTrigger: { id: 'r1' } };
  setHistoryPositions(item, 'pos-r1', 'pos-r1');
  const element = await mounted(t, row(item), { sessionId: 'routine-source' });
  await openMenu(element);
  await act(async () => entry('fork').click());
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
  const element = await mounted(t, replyRow(), { sessionId: 'reply-source' });
  await openMenu(element);
  await act(async () => entry('fork').click());
  assert.deepEqual(asked, [['reply-source', null, { throughPosition: 'pos-a1' }]]);
});

test('a bot’s chat, which is its only one, offers no fork', async (t) => {
  window.mixdogDesktop = { inheritSession: async () => assert.fail('forked') };
  publishAgentModeSessions([{ id: 'sess_run', sessionMode: 'agent' }]);
  t.after(() => publishAgentModeSessions([]));
  const rows = () => React.createElement(React.Fragment, null, row(prompt()), replyRow());
  const menus = (element) => element.querySelectorAll('button[aria-label="More actions"]').length;
  assert.equal(menus(await mounted(t, rows(), { sessionId: 'sess_task' })), 2);
  for (const chat of ['sess_home_lead', 'sess_room_room01', 'sess_run']) {
    const element = await mounted(t, rows(), { sessionId: chat });
    assert.equal(menus(element), 1, `${chat}: the reply’s alone`);
    await openMenu(element);
    assert.ok(document.querySelector('[data-action-id="quote"]'), chat);
    assert.equal(entry('fork'), null, chat);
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
    React.createElement(React.Fragment, null, row(prompt()), React.createElement(Failure)),
    { sessionId: 'failing' }
  );
  const fork = async () => {
    await openMenu(element);
    await act(async () => entry('fork').click());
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
