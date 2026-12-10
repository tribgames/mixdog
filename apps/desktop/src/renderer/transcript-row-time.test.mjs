// A fling mounts and re-renders response footers on every range change, so
// their time text must not build a new locale formatter per footer.
import assert from 'node:assert/strict';
import test from 'node:test';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';

test('response footers across many rows share one time formatter and keep the short time text', async () => {
  const { TranscriptResponseFooter } = await import('./transcript-row.tsx');
  const base = Date.UTC(2026, 0, 5, 9, 0);
  const items = Array.from({ length: 60 }, (_, index) => ({
    kind: 'assistant',
    id: `a${index}`,
    text: `reply ${index}`,
    at: base + index * 97_000,
  }));
  const expected = new Intl.DateTimeFormat('en', { timeStyle: 'short' });
  const RealFormat = Intl.DateTimeFormat;
  const realLocaleTime = Date.prototype.toLocaleTimeString;
  let formatters = 0;
  let localeTimes = 0;
  function CountingFormat(...args) {
    formatters++;
    return new RealFormat(...args);
  }
  CountingFormat.prototype = RealFormat.prototype;
  CountingFormat.supportedLocalesOf = RealFormat.supportedLocalesOf;
  Intl.DateTimeFormat = CountingFormat;
  Date.prototype.toLocaleTimeString = function toLocaleTimeString(...args) {
    localeTimes++;
    return realLocaleTime.apply(this, args);
  };
  let markup;
  try {
    markup = items.map((item) =>
      renderToStaticMarkup(React.createElement(TranscriptResponseFooter, { item, completion: item }))
    );
  } finally {
    Intl.DateTimeFormat = RealFormat;
    Date.prototype.toLocaleTimeString = realLocaleTime;
  }
  assert.ok(formatters + localeTimes <= 1, `formatters=${formatters} toLocaleTimeString=${localeTimes}`);
  items.forEach((item, index) => {
    assert.match(markup[index], new RegExp(`<time class="message-time">${expected.format(item.at)}</time>`));
  });
});

test('response footer falls back to completion.at when assistant item.at is absent', async () => {
  const { TranscriptResponseFooter } = await import('./transcript-row.tsx');
  const completionAt = Date.UTC(2026, 0, 5, 14, 25);
  const expected = new Intl.DateTimeFormat('en', { timeStyle: 'short' }).format(completionAt);
  const markup = renderToStaticMarkup(
    React.createElement(TranscriptResponseFooter, {
      item: { kind: 'assistant', id: 'a-no-at', text: 'reply without item.at' },
      completion: { kind: 'turndone', id: 'td-1', status: 'complete', at: completionAt },
    })
  );
  assert.match(markup, new RegExp(`<time class="message-time">${expected}</time>`));
});

test('user message renders its timestamp inside message-user-foot and omits it inside AgentChatRow', async () => {
  const { TranscriptRow } = await import('./transcript-row.tsx');
  const { AgentChatRow } = await import('./agent-chat-row.tsx');
  const sentAt = Date.UTC(2026, 0, 5, 11, 15);
  const expected = new Intl.DateTimeFormat('en', { timeStyle: 'short' }).format(sentAt);
  const userItem = { kind: 'user', id: 'u-1', text: 'hello', at: sentAt };

  const ordinaryMarkup = renderToStaticMarkup(React.createElement(TranscriptRow, { item: userItem }));
  assert.match(ordinaryMarkup, new RegExp(`<time class="message-user-time">${expected}</time>`));

  const botChatMarkup = renderToStaticMarkup(
    React.createElement(
      AgentChatRow,
      { place: { side: 'user', speaker: '', first: true, last: true, at: sentAt, newDay: false }, member: null },
      React.createElement(TranscriptRow, { item: userItem })
    )
  );
  assert.doesNotMatch(botChatMarkup, /class="message-user-time"/);
  assert.match(botChatMarkup, new RegExp(`<time class="mx-chat-time">${expected}</time>`));
});

test('agentChatPlace falls back to completion.at for assistant rows without item.at', async () => {
  const { agentChatPlace } = await import('./agent-chat-place.ts');
  const completionAt = Date.UTC(2026, 0, 5, 15, 45);
  const rows = [
    {
      _tag: 'AssistantPart',
      key: 's:a1',
      turnKey: 't1',
      item: { kind: 'assistant', id: 'a1', text: 'done' },
      completion: { kind: 'turndone', id: 'td1', status: 'complete', at: completionAt },
    },
  ];
  const place = agentChatPlace(rows, 0);
  assert.equal(place?.at, completionAt);
});

test('toggling message timestamps off hides ordinary and bot-chat times while keeping day dividers', async (t) => {
  const { TranscriptResponseFooter, TranscriptRow } = await import('./transcript-row.tsx');
  const { AgentChatRow } = await import('./agent-chat-row.tsx');
  const { setShowMessageTime } = await import('./message-time-preference.ts');
  const { setTimeFormat } = await import('./time-format-preference.ts');
  t.after(() => {
    setShowMessageTime(true);
    setTimeFormat('system');
  });

  const sentAt = Date.UTC(2026, 0, 5, 14, 30);
  const expected24h = new Intl.DateTimeFormat('en', { timeStyle: 'short', hourCycle: 'h23' }).format(sentAt);
  setTimeFormat('24h');
  setShowMessageTime(true);

  const userItem = { kind: 'user', id: 'u-toggle', text: 'ping', at: sentAt };
  const assistantItem = { kind: 'assistant', id: 'a-toggle', text: 'pong' };
  const completion = { kind: 'turndone', id: 'td-toggle', status: 'complete', at: sentAt };
  const place = { side: 'agent', speaker: '', first: true, last: true, at: sentAt, newDay: true };

  assert.match(
    renderToStaticMarkup(React.createElement(TranscriptRow, { item: userItem })),
    new RegExp(`<time class="message-user-time">${expected24h}</time>`)
  );
  assert.match(
    renderToStaticMarkup(React.createElement(TranscriptResponseFooter, { item: assistantItem, completion })),
    new RegExp(`<time class="message-time">${expected24h}</time>`)
  );
  assert.match(
    renderToStaticMarkup(React.createElement(AgentChatRow, { place, member: null }, React.createElement('p', null, 'pong'))),
    new RegExp(`<time class="mx-chat-time">${expected24h}</time>`)
  );

  setShowMessageTime(false);
  assert.doesNotMatch(renderToStaticMarkup(React.createElement(TranscriptRow, { item: userItem })), /<time\b/);
  assert.doesNotMatch(
    renderToStaticMarkup(React.createElement(TranscriptResponseFooter, { item: assistantItem, completion })),
    /<time\b/
  );
  const hiddenChat = renderToStaticMarkup(
    React.createElement(AgentChatRow, { place, member: null }, React.createElement('p', null, 'pong'))
  );
  assert.doesNotMatch(hiddenChat, /class="mx-chat-time"/);
  assert.match(hiddenChat, /class="mx-chat-day"/);
});
