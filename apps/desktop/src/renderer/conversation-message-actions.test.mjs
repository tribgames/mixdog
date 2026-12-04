import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { pretendToBeVisual: true },
  expose: ['HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'MutationObserver', 'navigator'],
});
window.HTMLElement.prototype.attachEvent ??= () => {};
window.HTMLElement.prototype.detachEvent ??= () => {};

const { TranscriptRow } = await import('./transcript-row.tsx');
const { useComposerMessageSelector } = await import('./use-composer-message-selector.ts');

async function mount(t, element) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () => root.render(element));
  return host;
}

test('user message actions copy the prompt and undo through the composer rewind path', async (t) => {
  const writes = [];
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: {
      writeText: async (value) => {
        writes.push(value);
      },
    },
  });
  const item = { id: 'u1', messageId: 'msg-not-the-target', kind: 'user', text: 'first prompt' };
  const copyHost = await mount(t, React.createElement(TranscriptRow, { item }));
  const copy = copyHost.querySelector('.message.user .message-copy');
  assert.ok(copy, 'user rows expose Copy');
  await act(async () => copy.click());
  assert.deepEqual(writes, ['first prompt']);

  const { ConversationMessageActionsProvider, useComposerRewindRegistration } = await import(
    './conversation-message-actions.tsx'
  );
  const calls = [];
  function ComposerSink() {
    const [draft, setDraft] = React.useState('');
    const textarea = React.useRef(null);
    const historyNavigation = React.useRef({ index: 0, seed: '' });
    const selector = useComposerMessageSelector({
      sessionId: 's1',
      userMessages: [],
      restoring: false,
      setRestoring() {},
      invokeCapability: async (capability, args) => {
        calls.push([capability, args, 's1']);
        return { text: 'first prompt' };
      },
      setDraft,
      textarea,
      historyNavigation,
      showNotice() {},
    });
    useComposerRewindRegistration('s1', selector.rewindToMessage);
    return React.createElement('textarea', { ref: textarea, value: draft, readOnly: true });
  }

  const host = await mount(
    t,
    React.createElement(
      ConversationMessageActionsProvider,
      { sessionId: 's1', busy: false, transitioning: false, readOnly: false },
      React.createElement(ComposerSink),
      React.createElement(TranscriptRow, { item })
    )
  );
  const undo = host.querySelector('.message.user .message-undo');
  assert.ok(undo, 'eligible user rows expose Undo to this point');
  await act(async () => undo.click());
  assert.equal(host.querySelector('textarea').value, 'first prompt');
  assert.deepEqual(calls, [['rewindToItem', ['u1', { revertChanges: true }], 's1']]);
});

test('undo is hidden for ineligible rows and disabled while the conversation cannot rewind', async (t) => {
  const { ConversationMessageActionsProvider } = await import('./conversation-message-actions.tsx');
  const hidden = [
    { id: 'u1', kind: 'user', text: 'archived', archived: true },
    { id: 'u1', kind: 'user', text: 'pending', pending: true },
    { id: 'u1', kind: 'user', text: 'steered', steered: true },
    { id: 'u1', kind: 'user', text: 'room', room: { kind: 'speech' } },
    { id: 'u1', kind: 'user', text: 'bot', fromAgent: 'agent-1' },
    { kind: 'user', text: 'no id' },
  ];
  for (const item of hidden) {
    const host = await mount(
      t,
      React.createElement(
        ConversationMessageActionsProvider,
        { sessionId: 's1', busy: false, transitioning: false, readOnly: false },
        React.createElement(TranscriptRow, { item })
      )
    );
    assert.equal(host.querySelector('.message-undo'), null, item.text);
    assert.ok(host.querySelector('.message-copy'), `${item.text} still copies`);
  }
  for (const props of [
    { busy: true },
    { transitioning: true },
    { readOnly: true },
  ]) {
    const host = await mount(
      t,
      React.createElement(
        ConversationMessageActionsProvider,
        { sessionId: 's1', busy: false, transitioning: false, readOnly: false, ...props },
        React.createElement(TranscriptRow, { item: { id: 'u1', kind: 'user', text: 'prompt' } })
      )
    );
    assert.equal(host.querySelector('.message-undo')?.disabled, true, JSON.stringify(props));
  }
});

test('assistant copy is added only in agent chat and preserves the exact Markdown', async (t) => {
  const { ConversationMessageActionsProvider } = await import('./conversation-message-actions.tsx');
  const writes = [];
  Object.defineProperty(navigator, 'clipboard', {
    configurable: true,
    value: {
      writeText: async (value) => {
        writes.push(value);
      },
    },
  });
  const text = '**answer**\n\n```js\nconst x = 1;\n```';
  const item = { id: 'a1', kind: 'assistant', text };
  const agentHost = await mount(
    t,
    React.createElement(
      ConversationMessageActionsProvider,
      { sessionId: 's1', busy: false, transitioning: false, readOnly: false, agentMode: true },
      React.createElement(TranscriptRow, { item })
    )
  );
  await act(async () => agentHost.querySelector('.message.assistant .message-copy').click());
  assert.deepEqual(writes, [text]);

  const conversationHost = await mount(
    t,
    React.createElement(
      ConversationMessageActionsProvider,
      { sessionId: 's1', busy: false, transitioning: false, readOnly: false },
      React.createElement(TranscriptRow, {
        item,
        completion: { kind: 'turndone', status: 'complete', elapsedMs: 1000 },
      })
    )
  );
  assert.equal(conversationHost.querySelector('.message-copy'), null);
  assert.ok(conversationHost.querySelector('footer .response-copy'));
});
