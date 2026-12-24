// A bot chat's bubbles offer the coding transcript's own copy: a reply that ends its turn copies the turn's replies
// as their markdown source (the response footer's Copy response), a sent message its text (Copy message). The reply's ⋯
// quotes that same text, or copies it plain.
import assert from 'node:assert/strict';
import test from 'node:test';
import { preloadSyncMarkdownParser } from './markdown-worker-client.ts';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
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
test.after(() => restore());
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
globalThis.CSS ??= { escape: (value) => value };
const copied = [];
Object.defineProperty(window.navigator, 'clipboard', {
  configurable: true,
  value: { writeText: async (text) => void copied.push(text) },
});

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { roomSessionId } = await import('../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs');
const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');
const { useTranscriptRows } = await import('./use-conversation-rows.ts');
const { MessageUndoProvider } = await import('./message-undo.tsx');
const { quotedPassage, replyQuotesFor, resetReplyQuotes } = await import('./reply-quotes.ts');

const HOME = 'sess_home_copy-bot';
const AT = new Date(2026, 9, 19, 13, 36).getTime();
const FIRST = 'Checking the **chart** first.';
const LAST = 'Fixed it:\n\n- `legend.ts` now reads the theme\n- [docs](https://example.com)';
const PROMPT = 'Fix the *chart* colours';
/** One turn as the session stores it: the prompt, two replies, the turn's end naming the last. */
const turn = (last) => [
  { kind: 'user', id: 'u1', text: PROMPT, at: AT },
  { kind: 'assistant', id: 'a1', text: FIRST, at: AT },
  { kind: 'assistant', id: 'a2', text: last, at: AT, turnFinal: true },
  { kind: 'turndone', id: 'd1', status: 'completed', at: AT, elapsedMs: 4_000, finalAssistantId: 'a2' },
];

/** The items as a pane shows them: the production row aggregation (useTranscriptRows), then the row renderer. */
async function mounted(t, sessionId, items, agentMode, room = false) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  function Rows() {
    const { settledTurnKeys, transcriptRows } = useTranscriptRows({
      identity: sessionId,
      sessionKey: sessionId,
      settledItems: items,
      settledRowItems: items,
      failedTurnKeys: undefined,
      precomputedTurnKeys: undefined,
      pendingItems: [],
      liveItem: null,
      busy: false,
      commandBusy: false,
      commandActivityVisible: false,
      optimisticActivityStartedAt: 0,
      room,
    });
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot: { sessionId },
      disclosureScope: sessionId,
      readOnly: false,
      transitioning: false,
      renderAssistantRow: undefined,
      onOpenSettings() {},
      settledItems: items,
      settledTurnKeys,
      optimisticActivityStartedAt: 0,
      submit: async () => true,
      questionCard: null,
      agentMode,
    });
    return transcriptRows.map((row, index) =>
      React.createElement(
        'div',
        { key: row.key, 'data-row': row.item?.id ?? row.key },
        renderTranscriptRow(row, index, transcriptRows)
      )
    );
  }
  await act(async () =>
    root.render(
      React.createElement(MessageUndoProvider, { enabled: true, steer: null, sessionId }, React.createElement(Rows))
    )
  );
  return host;
}

async function copyOf(button) {
  copied.length = 0;
  await act(async () => button.click());
  assert.equal(copied.length, 1, 'one write to the clipboard');
  return copied[0];
}

/** Quotes a bubble's text from its ⋯, whose items it also checks. */
async function quoteOf(sessionId, bubble) {
  resetReplyQuotes();
  await act(async () => bubble.querySelector('.mx-chat-actions button[aria-label="More actions"]').click());
  assert.deepEqual(
    [...document.querySelectorAll('[role="menuitem"]')].map((item) => item.textContent),
    ['Quote', 'Copy without formatting']
  );
  await act(async () => document.querySelector('[data-action-id="quote"]').click());
  return replyQuotesFor(sessionId);
}

const row = (host, id) => host.querySelector(`[data-row="${id}"]`);

/** The closing reply's copy in the coding transcript and in a bot chat of the same items: what each writes. */
async function replyCopies(t, items) {
  const session = await mounted(t, 'sess_coding_copy', items, false);
  const chat = await mounted(t, HOME, items, true);
  const sessionReply = row(session, 'a2').querySelector('.response-copy');
  const chatReply = row(chat, 'a2').querySelector('.mx-chat-actions > .response-copy');
  assert.ok(sessionReply, 'the coding transcript’s Copy response');
  assert.ok(chatReply, 'the bot chat’s Copy response');
  return {
    session,
    chat,
    sessionReply,
    chatReply,
    sessionText: await copyOf(sessionReply),
    chatText: await copyOf(chatReply),
  };
}

test('a bot chat copies a whole reply and a sent message as the coding transcript does', async (t) => {
  await preloadSyncMarkdownParser();
  const { session, chat, sessionReply, chatReply, sessionText, chatText } = await replyCopies(t, turn(LAST));
  assert.equal(chatReply.getAttribute('aria-label'), sessionReply.getAttribute('aria-label'));
  assert.equal(chatReply.className, sessionReply.className, 'the same control');
  assert.equal(chatText, sessionText, 'what the coding transcript copies');
  assert.equal(chatText, `${FIRST}\n\n${LAST}`, 'the turn’s replies, markdown source');
  assert.notEqual(chatText, row(chat, 'a2').querySelector('.message-body').textContent, 'not the rendered text');

  // A part the turn goes on after carries no copy of its own, as in the coding transcript.
  assert.equal(row(chat, 'a1').querySelector('.mx-chat-actions'), null);
  assert.equal(row(session, 'a1').querySelector('.response-copy'), null);

  // The actions end the time's line under the bubble.
  const foot = row(chat, 'a2').querySelector('.mx-chat-column > .mx-chat-foot');
  assert.ok(foot, 'one foot line under the bubble');
  assert.deepEqual(
    [...foot.children].map((node) => node.className),
    ['mx-chat-time', 'mx-chat-actions'],
    'the time, then the copy and its ⋯'
  );
  assert.deepEqual(await quoteOf(HOME, row(chat, 'a2')), [quotedPassage(chatText)]);

  const chatSent = row(chat, 'u1').querySelector('.message-user-actions .message-actions');
  const sessionSent = row(session, 'u1').querySelector('.message-user-actions .message-actions');
  assert.equal(chatSent.getAttribute('aria-label'), sessionSent.getAttribute('aria-label'));
  const sentText = await copyOf(chatSent);
  assert.equal(sentText, PROMPT, 'the message as sent');
  assert.equal(sentText, await copyOf(sessionSent));
});

test('a greeting copies what its bubbles show: the turn’s replies without the suggestions comment', async (t) => {
  await preloadSyncMarkdownParser();
  const said = 'Hi! What should we **build** today?';
  const greeting = `${said}\n\n<!-- mixdog:suggestions ["Show open PRs", "Change the interval"] -->`;
  const { chat, chatText } = await replyCopies(t, turn(greeting));
  assert.equal(chatText, `${FIRST}\n\n${said}`);
  assert.doesNotMatch(
    row(chat, 'a2').querySelector('.message-body').textContent,
    /mixdog:suggestions/,
    'shown without it'
  );

  // A greeting the turn goes on after: its comment is left out, the later reply kept.
  const [prompt, , , end] = turn(LAST);
  const opened = [
    prompt,
    { kind: 'assistant', id: 'a1', text: greeting, at: AT },
    { kind: 'assistant', id: 'a2', text: LAST, at: AT, turnFinal: true },
    end,
  ];
  const later = await mounted(t, HOME, opened, true);
  assert.equal(await copyOf(row(later, 'a2').querySelector('.response-copy')), `${said}\n\n${LAST}`);
});

test('a room member’s words copy whole; a run’s earlier bubble keeps its copy beside the bubble', async (t) => {
  await preloadSyncMarkdownParser();
  const speech = (id, text) => ({
    kind: 'notice',
    id,
    text,
    at: AT,
    room: { kind: 'speech', speaker: 'rel', name: 'Release' },
  });
  const room = roomSessionId('copy01');
  const chat = await mounted(t, room, [speech('s1', FIRST), speech('s2', LAST)], true, true);
  const earlier = row(chat, 's1').querySelector('.mx-chat-line > .mx-chat-actions > .response-copy');
  assert.ok(earlier, 'no time under it: the copy sits beside the bubble');
  assert.equal(await copyOf(earlier), FIRST);
  const last = row(chat, 's2').querySelector('.mx-chat-foot > .mx-chat-actions > .response-copy');
  assert.ok(last, 'the run’s last bubble: beside its time');
  assert.equal(await copyOf(last), LAST);
  assert.deepEqual(await quoteOf(room, row(chat, 's1')), [FIRST]);
});
