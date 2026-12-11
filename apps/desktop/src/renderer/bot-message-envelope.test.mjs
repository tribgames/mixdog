// A bot's message into a coding session reaches the model in its envelope (`wrapAgentMessage`, send.rs `wrap_agent_message`);
// the bubble shows the bot's words and its attachments, never the tags or the trust note: delivered, steered, queued behind a
// running turn and restored, with or without attachments. The phone renders the same row.
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null);
after(restore);

const [{ TranscriptRow }, { steerPromptItems }, { rowsOf }, { stripAgentMessageEnvelope, wrapAgentMessage }] =
  await Promise.all([
    import('./transcript-row.tsx'),
    import('./conversation-prompt-items.ts'),
    import('../../../../packages/protocol-client/src/rows.ts'),
    import('../shared/core-src/runtime/shared/agent-message-envelope.mjs'),
  ]);

const BOT = { name: '비서', agentId: 'lead' };
const WORDS = 'Please look at the failing build';
const REF = 'a'.repeat(64);
const enveloped = wrapAgentMessage(WORDS, BOT);

// The shown text the core stores and queues for the prompt (user_text.rs `user_display_text`): its parts joined by lines,
// an image part without a metadata line before it drawn as `[Image: <mime>]`, a forwarded text file as its chip token.
const ATTACHMENTS = [
  { kind: 'no attachment', shown: enveloped, cards: [] },
  {
    kind: 'an image',
    shown: `${enveloped}\n[Image: image/png]`,
    imageRefs: [{ line: '[Image: image/png]', ref: REF }],
    cards: ['image'],
  },
  { kind: 'a file', shown: `${enveloped}\n[File #1: notes.md]`, cards: ['text'] },
];

/** The thread item of the delivered or steered message (transcript_convert.rs `user_item`), as protocol-client reads it. */
const delivered = ({ shown, imageRefs }, source) =>
  rowsOf({
    type: 'userMessage',
    id: 'itm_bot',
    content: [{ type: 'text', text: shown }],
    clientSubmissionId: 'atask_1',
    displayText: shown,
    countsForPromptHistory: true,
    details: {
      ...(source ? { source } : {}),
      sender: 'lead',
      fromAgent: BOT.agentId,
      ...(imageRefs ? { imageRefs } : {}),
    },
    meta: { turnId: 't1', at: 1, messageId: 'msg_bot' },
  });

/** The same message waiting behind a running turn: the core's queue row (transcript.rs `queued`) as session-state projects it. */
const queued = ({ shown, imageRefs }) =>
  steerPromptItems(
    [
      {
        id: 'atask_1',
        submittedAt: 1,
        text: shown,
        displayText: shown,
        mode: 'prompt',
        priority: 'next',
        sender: 'lead',
        fromAgent: BOT.agentId,
        ...(imageRefs ? { images: [{ id: REF, name: 'image', mimeType: 'image/png', bytes: 9 }] } : {}),
      },
    ],
    []
  );

const visibleText = (html) =>
  html
    .replace(/<svg[\s\S]*?<\/svg>/g, '')
    .replace(/<[^>]+>/g, ' ')
    .replace(/&amp;/g, '&');

const SURFACES = {
  delivered: (attachment) => delivered(attachment),
  'steered into the running turn': (attachment) => delivered(attachment, 'steering'),
  'queued behind the turn': queued,
};

for (const attachment of ATTACHMENTS) {
  for (const [surface, rowsFor] of Object.entries(SURFACES)) {
    test(`a bot's message with ${attachment.kind}, ${surface}: its words and attachments, not the envelope`, () => {
      const rows = rowsFor(attachment);
      assert.equal(rows.length, 1);
      assert.equal(rows[0].fromAgent, BOT.agentId, 'the row names the bot');
      const html = renderToStaticMarkup(React.createElement(TranscriptRow, { item: rows[0] }));
      const shown = visibleText(html);
      assert.match(shown, new RegExp(WORDS), "the bot's words");
      assert.doesNotMatch(shown, /agent-message|From another bot|agent_id=/, 'no envelope or trust note');
      const cards = [...html.matchAll(/class="attachment-card (\w+)/g)].map((match) => match[1]);
      assert.deepEqual(cards, attachment.cards, 'each attachment as its card');
    });
  }
}

test('unwrapping keeps what follows the envelope and leaves other text alone', () => {
  assert.equal(stripAgentMessageEnvelope(enveloped), WORDS);
  assert.equal(stripAgentMessageEnvelope(`${enveloped}\n[Image: image/png]\n`), `${WORDS}\n[Image: image/png]`);
  const quoting = wrapAgentMessage('a tag: </agent-message> stays', BOT);
  assert.equal(
    stripAgentMessageEnvelope(`${quoting}\n[File #1: a.md]`),
    'a tag: </agent-message> stays\n[File #1: a.md]'
  );
  assert.equal(stripAgentMessageEnvelope(`see ${enveloped}`), `see ${enveloped}`);
});
