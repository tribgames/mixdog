// Every attachment kind the composer accepts shows as its thumbnail / chip in the user bubble, never also as placeholder words
// ("[Image]", "[File: …]"), and never goes missing: in this pane's pending bubble, the bubble of a message queued behind a running turn,
// the settled row, and a restored or sent paste. The phone renders the same row.
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { installTestDom } from './test-support/test-dom.mjs';

// The attachment cards read the desktop bridge off `window`.
const { restore } = installTestDom(null);
after(restore);

const [
  { TranscriptRow },
  { buildSubmissionContent },
  { desktopPromptDisplayText, pendingPromptImages, pendingPromptTranscriptItems, steerPromptItems },
  { pastedTextFields },
  { registerSentAttachments, sentAttachmentData },
  { AttachmentCard },
] = await Promise.all([
  import('./transcript-row.tsx'),
  import('./use-composer-submission.ts'),
  import('./conversation-prompt-items.ts'),
  import('./composer-support.tsx'),
  import('./attachment-menu.ts'),
  import('./attachment-card.tsx'),
]);
const PNG = Buffer.from('png bytes').toString('base64');
const PDF = Buffer.from('%PDF-1.4 pdf bytes').toString('base64');
const DOCX = Buffer.from('PK docx bytes').toString('base64');

const image = (id, name = 'Pasted image', mimeType = 'image/png') => ({
  id,
  name,
  kind: 'image',
  mimeType,
  data: PNG,
  token: '',
});
const pdf = (id, name = 'report.pdf') => ({
  id,
  name,
  kind: 'pdf',
  mimeType: 'application/pdf',
  data: PDF,
  token: `[PDF #${id}: ${name}]`,
  chipOnly: true,
});
const office = (id, name = 'plan.docx') => ({
  id,
  name,
  kind: 'office',
  mimeType: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
  data: DOCX,
  token: `[File #${id}: ${name}]`,
  chipOnly: true,
});
const media = (id, name, mimeType) => ({
  id,
  name,
  kind: 'media',
  mimeType,
  data: DOCX,
  token: `[File #${id}: ${name}]`,
  chipOnly: true,
});
const textFile = (id, name = 'main.ts') => ({
  id,
  name,
  kind: 'text',
  mimeType: 'text/plain',
  data: 'export const answer = 42;\n',
  token: `[File #${id}: ${name}]`,
  source: 'file',
  chipOnly: true,
});
const pastedText = (id) => ({
  id,
  ...pastedTextFields(id, Array.from({ length: 30 }, (_, line) => `line ${line + 1}`).join('\n')),
  kind: 'text',
  mimeType: 'text/plain',
  source: 'paste',
  chipOnly: true,
});

// What the composer sends for each kind. Files it cannot attach, and folders,
// go in as their path (words the user can edit);
// a voice recording is dictated into the draft as text.
const CASES = [
  { kind: 'pasted image', draft: '', attachments: [image(1)], cards: ['image'], text: '' },
  { kind: 'image file', draft: '', attachments: [image(1, 'photo.jpg', 'image/jpeg')], cards: ['image'], text: '' },
  {
    kind: 'several pasted images',
    draft: '',
    attachments: [image(1), image(2), image(3)],
    cards: ['image', 'image', 'image'],
    text: '',
  },
  { kind: 'PDF', draft: '', attachments: [pdf(1)], cards: ['pdf'], text: '' },
  { kind: 'office document', draft: '', attachments: [office(1)], cards: ['office'], text: '' },
  { kind: 'text / code file', draft: '', attachments: [textFile(1)], cards: ['text'], text: '' },
  { kind: 'pasted text', draft: '', attachments: [pastedText(1)], cards: ['pasted'], text: '' },
  { kind: 'audio', draft: '', attachments: [media(1, 'memo.mp3', 'audio/mpeg')], cards: ['media'], text: '' },
  { kind: 'video', draft: '', attachments: [media(1, 'demo.mp4', 'video/mp4')], cards: ['media'], text: '' },
  { kind: 'large video (path)', draft: 'C:\\clips\\demo.mp4', attachments: [], cards: [], text: 'C:\\clips\\demo.mp4' },
  {
    kind: 'mixed attachments',
    draft: '',
    attachments: [image(1), pdf(2), office(3), textFile(4), pastedText(5)],
    cards: ['image', 'pasted', 'pdf', 'office', 'text'],
    text: '',
  },
  { kind: 'image plus text', draft: 'what is this?', attachments: [image(1)], cards: ['image'], text: 'what is this?' },
  {
    kind: 'files plus text',
    draft: 'review these',
    attachments: [pdf(1), textFile(2)],
    cards: ['pdf', 'text'],
    text: 'review these',
  },
];

/** What the composer submits (`use-composer-submission.ts` send). */
function submission({ draft, attachments }, id) {
  const built = buildSubmissionContent(draft, attachments);
  const displayText = built.expandedText.trim();
  const options = {
    id,
    ...(displayText ? { displayText } : {}),
    ...(Object.keys(built.pastedImages).length ? { pastedImages: built.pastedImages } : {}),
    ...(Object.keys(built.pastedTexts).length ? { pastedTexts: built.pastedTexts } : {}),
  };
  return { content: built.content, options };
}

/** The rows a message shows before the turn settles: this pane's optimistic row, and the same row queued behind a running turn. */
function rowsOf(c) {
  const id = `sub_${c.kind.replace(/\W+/g, '_')}`;
  const { content, options } = submission(c, id);
  const images = pendingPromptImages(options);
  const optimistic = {
    id,
    kind: 'user',
    text: desktopPromptDisplayText(content, options),
    pending: true,
    accepted: false,
    submittedAt: 1,
    ...(images.length ? { images } : {}),
  };
  return {
    pending: pendingPromptTranscriptItems([optimistic], []),
    'pending behind the turn (this pane)': steerPromptItems([], [{ ...optimistic, queuedBehindTurn: true }]),
    // The settled row, as the transcript holds it: the words the user wrote and the images they pasted.
    settled: [{ kind: 'user', id, text: options.displayText ?? '', ...(images.length ? { images } : {}) }],
  };
}
const PLACEHOLDER = /\[(?:Image|File|PDF|Video|Audio|Pasted text)\b[^\]]*\]|Attached prompt/;
const visibleText = (html) =>
  html
    .replace(/<svg[\s\S]*?<\/svg>/g, '')
    .replace(/<[^>]+>/g, ' ')
    .replace(/&amp;/g, '&');

test('a sound or video chip is the file chip with its own icon', () => {
  const card = (attachment) => {
    const { settled } = rowsOf({ kind: attachment.name, draft: '', attachments: [attachment] });
    return renderToStaticMarkup(React.createElement(TranscriptRow, { item: settled[0] }));
  };
  assert.match(card(media(1, 'memo.opus', 'audio/ogg')), /attachment-card-shot"><svg[^>]*lucide-music/);
  const video = card(media(1, 'demo.mkv', 'video/x-matroska'));
  assert.match(video, /attachment-card-shot"><svg[^>]*lucide-video/);
  assert.match(video, /attachment-card-name">demo\.mkv<.*file-type-word file-tone-file">MKV</);
});

test('a sent file whose name does not say its type is drawn by the type it was stored under', () => {
  const html = (item) => renderToStaticMarkup(React.createElement(TranscriptRow, { item }));
  const row = (attachment) => rowsOf({ kind: attachment.name, draft: '', attachments: [attachment] }).settled[0];
  const music = /class="attachment-card media"[^>]*>.*attachment-card-shot"><svg[^>]*lucide-music/;

  const kept = { ...row(media(1, 'voice note', 'audio/mpeg')), id: 'sent-kept' };
  registerSentAttachments('sent-kept', sentAttachmentData([media(1, 'voice note', 'audio/mpeg')]));
  assert.match(html(kept), music);
  assert.doesNotMatch(html(kept), /attachment-card-frame/, 'its base64 is no text to draw');
  const document = { ...row(office(1, 'plan')), id: 'sent-office' };
  registerSentAttachments('sent-office', sentAttachmentData([office(1, 'plan')]));
  assert.match(html(document), /class="attachment-card office"/);
  assert.doesNotMatch(html(document), /attachment-card-frame/);

  const record = (mimeType, kind = 'file') => ({ id: 'a1', kind, name: 'voice note', mimeType, size: 9 });
  const stored = (attachment) => html({ ...row(media(1, 'voice note', 'audio/mpeg')), attachments: [attachment] });
  assert.match(stored(record('audio/mpeg')), music);
  assert.match(stored(record('application/pdf')), /class="attachment-card pdf"/);
  assert.match(stored(record('text/plain', 'text')), /class="attachment-card text"/);
});

test('a sound-only recording in a container video shares shows the sound icon', () => {
  const icon = (props) => renderToStaticMarkup(React.createElement(AttachmentCard, { kind: 'media', ...props }));
  for (const [name, mimeType] of [
    ['take.mp4', 'audio/mp4'],
    ['take.mov', 'audio/mp4'],
    ['take.webm', 'audio/webm'],
    ['take.3gp', 'audio/3gpp'],
  ]) {
    assert.match(icon({ name, mimeType }), /lucide-music/, name);
  }
  assert.match(icon({ name: 'take.mp4', mimeType: 'video/mp4' }), /lucide-video/);
  assert.match(icon({ name: 'take.mp4' }), /lucide-video/);
  const { settled } = rowsOf({ kind: 'mp4', draft: '', attachments: [media(1, 'take.mp4', 'audio/mp4')] });
  const sent = {
    ...settled[0],
    attachments: [{ id: 'a1', kind: 'file', name: 'take.mp4', mimeType: 'audio/mp4', size: 9 }],
  };
  assert.match(renderToStaticMarkup(React.createElement(TranscriptRow, { item: sent })), /lucide-music/);
});

test('each image part names its pasted entry by id, in the order sent, whatever order the ids are in', async () => {
  const { promptRestoreRecord } = await import('./steer-actions.ts');
  // A queued a.png (id 1) restored behind b.png (id 2) already in the composer: the images go out as [b, a].
  const [a, b] = [Buffer.from('a bytes').toString('base64'), Buffer.from('b bytes').toString('base64')];
  const built = buildSubmissionContent('', [
    { ...image(2, 'b.png'), data: b },
    { ...image(1, 'a.png'), data: a },
  ]);
  const parts = built.content.filter((part) => part.type === 'image');
  assert.deepEqual(
    parts.map((part) => [part.pasteId, part.data]),
    [
      [2, b],
      [1, a],
    ]
  );
  assert.deepEqual(
    Object.entries(built.pastedImages).map(([key, entry]) => [key, entry.filename]),
    [
      ['1', 'a.png'],
      ['2', 'b.png'],
    ]
  );
  // Taken back to the composer, each entry gets its own image's bytes, and the composer gets the images in the order sent.
  const restored = promptRestoreRecord(built.content, { pastedImages: built.pastedImages });
  assert.deepEqual(
    Object.entries(restored.pastedImages).map(([key, entry]) => [key, entry.filename, entry.content]),
    [
      ['1', 'a.png', a],
      ['2', 'b.png', b],
    ]
  );
  const { restoreAttachmentsFromRecord } = await import('./composer-attachment-restore.ts');
  const composer = restoreAttachmentsFromRecord(restored, restored.text, {
    reservedIds: new Set(),
    sequence: { current: 3 },
  });
  assert.deepEqual(
    composer.attachments.map((attachment) => [attachment.id, attachment.name, attachment.data]),
    [
      [2, 'b.png', b],
      [1, 'a.png', a],
    ]
  );
  // Sent again, they go out in that order, each part naming its own entry.
  const again = buildSubmissionContent('', composer.attachments);
  assert.deepEqual(
    again.content.filter((part) => part.type === 'image').map((part) => [part.pasteId, part.data]),
    [
      [2, b],
      [1, a],
    ]
  );
});

test('a queued message the core hands back puts its images in the composer in the order sent', async () => {
  const { restoreAttachmentsFromRecord } = await import('./composer-attachment-restore.ts');
  const [a, b] = [Buffer.from('a bytes').toString('base64'), Buffer.from('b bytes').toString('base64')];
  // `thread/queue/delete` with restore: the table keyed by ids, each image with the place it was sent at.
  const reply = {
    count: 1,
    ids: ['q1'],
    text: '',
    pastedImages: {
      1: { id: 1, type: 'image', mediaType: 'image/png', filename: 'a.png', content: a, order: 1 },
      2: { id: 2, type: 'image', mediaType: 'image/png', filename: 'b.png', content: b, order: 0 },
    },
  };
  const composer = restoreAttachmentsFromRecord(reply, reply.text, {
    reservedIds: new Set(),
    sequence: { current: 3 },
  });
  assert.deepEqual(
    composer.attachments.map((attachment) => [attachment.id, attachment.name, attachment.data]),
    [
      [2, 'b.png', b],
      [1, 'a.png', a],
    ]
  );
  // A 1.5.5 core sends no order: the table's.
  for (const entry of Object.values(reply.pastedImages)) delete entry.order;
  const plain = restoreAttachmentsFromRecord(reply, reply.text, { reservedIds: new Set(), sequence: { current: 3 } });
  assert.deepEqual(
    plain.attachments.map((attachment) => attachment.name),
    ['a.png', 'b.png']
  );
});

test('a restored paste whose line count was not worked out still shows as its chip', () => {
  const html = renderToStaticMarkup(
    React.createElement(TranscriptRow, { item: { kind: 'user', id: 'r1', text: 'see\n[Pasted text #1]' } })
  );
  assert.deepEqual(
    [...html.matchAll(/class="attachment-card (\w+)/g)].map((match) => match[1]),
    ['pasted']
  );
  assert.doesNotMatch(visibleText(html), PLACEHOLDER);
  assert.doesNotMatch(visibleText(html), /undefined|NaN/);
});

test('a sent paste with its text on hand shows the original inline, in place; without it the card stays', async () => {
  const { registerSentAttachments } = await import('./attachment-menu.ts');
  const token = '[Pasted text #1 +2 lines]';
  registerSentAttachments('inline-1', [
    { token, kind: 'text', name: 'Pasted text · 2 lines', mimeType: 'text/plain', data: 'alpha\nbeta', paste: true },
  ]);
  const text = `before\n${token}\nafter`;
  const inline = renderToStaticMarkup(
    React.createElement(TranscriptRow, { item: { kind: 'user', id: 'inline-1', text } })
  );
  assert.doesNotMatch(inline, /class="attachment-card/);
  assert.match(visibleText(inline).replace(/\s+/g, ' '), /before alpha beta after/);
  assert.doesNotMatch(visibleText(inline), PLACEHOLDER);
  const card = renderToStaticMarkup(
    React.createElement(TranscriptRow, { item: { kind: 'user', id: 'inline-missing', text } })
  );
  assert.deepEqual(
    [...card.matchAll(/class="attachment-card (\w+)/g)].map((match) => match[1]),
    ['pasted']
  );
});

for (const c of CASES) {
  test(`${c.kind}: chips only, no placeholder words, nothing dropped`, () => {
    for (const [state, rows] of Object.entries(rowsOf(c))) {
      const where = `${c.kind} / ${state}`;
      assert.equal(rows.length, 1, `${where}: the bubble is kept`);
      const html = renderToStaticMarkup(React.createElement(TranscriptRow, { item: rows[0] }));
      assert.match(html, /<article class="message user/, `${where}: the row renders`);
      const cards = [...html.matchAll(/class="attachment-card (\w+)/g)].map((match) => match[1]);
      assert.deepEqual(cards.sort(), [...c.cards].sort(), `${where}: every attachment as its card`);
      const body = /<div class="message-body"[^>]*>([\s\S]*?)<\/div>/.exec(html);
      if (c.text) assert.equal(visibleText(body?.[1] ?? '').trim(), c.text, `${where}: the words`);
      else assert.equal(body, null, `${where}: no text bubble`);
      assert.doesNotMatch(visibleText(html), PLACEHOLDER, `${where}: no placeholder text`);
    }
  });
}
