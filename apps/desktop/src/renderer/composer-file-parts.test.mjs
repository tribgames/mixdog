import assert from 'node:assert/strict';
import test from 'node:test';

import { requiredPromptContent } from '../main/ipc-validation.ts';
import { foldAttachmentTokens, restoreAttachmentsFromRecord } from './composer-attachment-restore.ts';
import { attachmentFromFile, attachmentPolicyError } from './composer-attachments.ts';
import {
  ATTACHMENT_ACCEPT,
  MAX_COMPOSER_ATTACHMENTS,
  MAX_INLINE_FILE_BASE64_TOTAL,
  MAX_OFFICE_FILE_BYTES,
} from './composer-support.tsx';
import { buildSubmissionContent } from './use-composer-submission.ts';
import {
  MAX_PROMPT_FILE_BASE64_LENGTH,
  MAX_PROMPT_FILE_BASE64_TOTAL,
  MAX_PROMPT_FILES,
  OFFICE_MIME_BY_EXTENSION,
} from '../shared/prompt-limits.ts';
import { MEDIA_FORMATS } from '../shared/media-formats.ts';

const base64Length = (bytes) => Math.ceil(bytes / 3) * 4;

function filePart(mimeType, data = 'UEs=') {
  return { type: 'file', data, mimeType, filename: 'a' };
}

test('the IPC validator accepts every OOXML MIME type the composer produces', () => {
  for (const [extension, mimeType] of Object.entries(OFFICE_MIME_BY_EXTENSION)) {
    assert.ok(ATTACHMENT_ACCEPT.includes(`.${extension}`));
    const content = requiredPromptContent([{ type: 'text', text: 'hi' }, filePart(mimeType)]);
    assert.equal(content[1].mimeType, mimeType);
  }
  assert.throws(() => requiredPromptContent([filePart('application/x-msdownload')]), /unsupported/);
});

test('every audio and video format is offered, attaches as its canonical type and passes the IPC validator', async () => {
  for (const { mime, aliases, extensions } of MEDIA_FORMATS) {
    for (const type of [mime, ...aliases]) assert.ok(ATTACHMENT_ACCEPT.split(',').includes(type), type);
    for (const extension of extensions) {
      assert.ok(ATTACHMENT_ACCEPT.split(',').includes(`.${extension}`), extension);
      const name = `clip.${extension.toUpperCase()}`;
      const attachment = await attachmentFromFile(new File(['media'], name), { id: 4 });
      assert.deepEqual(
        { kind: attachment.kind, mimeType: attachment.mimeType, token: attachment.token },
        { kind: 'media', mimeType: mime, token: `[File #4: ${name}]` }
      );
      const { content } = buildSubmissionContent('hear this', [attachment]);
      assert.deepEqual(requiredPromptContent(content)[1], {
        type: 'file',
        data: Buffer.from('media').toString('base64'),
        mimeType: mime,
        filename: name,
      });
    }
  }
});

test('a Hangul document is picked and sent under every name its type goes by', () => {
  const { hwp, hwpx } = OFFICE_MIME_BY_EXTENSION;
  assert.deepEqual([hwp, hwpx], ['application/x-hwp', 'application/hwp+zip']);
  const accepted = ATTACHMENT_ACCEPT.split(',');
  for (const [mimeType, canonical] of [
    [hwp, hwp],
    ['application/haansofthwp', hwp],
    ['application/vnd.hancom.hwp', hwp],
    [hwpx, hwpx],
    ['application/haansofthwpx', hwpx],
    ['application/vnd.hancom.hwpx', hwpx],
  ]) {
    assert.ok(accepted.includes(mimeType), mimeType);
    assert.equal(requiredPromptContent([filePart(mimeType)])[0].mimeType, canonical, mimeType);
  }
  assert.ok(accepted.includes('.hwp') && accepted.includes('.hwpx'));
});

test('composer file limits never exceed what the IPC validator accepts', () => {
  assert.ok(MAX_COMPOSER_ATTACHMENTS <= MAX_PROMPT_FILES);
  assert.ok(base64Length(MAX_OFFICE_FILE_BYTES) <= MAX_PROMPT_FILE_BASE64_LENGTH);
  assert.ok(MAX_INLINE_FILE_BASE64_TOTAL <= MAX_PROMPT_FILE_BASE64_TOTAL);
  const docx = OFFICE_MIME_BY_EXTENSION.docx;
  const many = Array.from({ length: MAX_COMPOSER_ATTACHMENTS }, () => filePart(docx));
  assert.equal(requiredPromptContent(many).length, MAX_COMPOSER_ATTACHMENTS);
  assert.throws(() => requiredPromptContent([...many, filePart(docx)]), /too many prompt files/);
  const half = 'A'.repeat(MAX_PROMPT_FILE_BASE64_TOTAL / 2);
  requiredPromptContent([filePart(docx, half), filePart(docx, half)]);
  assert.throws(() => requiredPromptContent([filePart(docx, half), filePart(docx, `${half}AAAA`)]), /too large/);
});

test('the composer budget rejects what the IPC combined file cap would reject', () => {
  const office = (data) => ({ id: 2, name: 'b.docx', kind: 'office', mimeType: 'x', data, token: '' });
  const existing = [{ ...office('A'.repeat(MAX_INLINE_FILE_BASE64_TOTAL)), id: 1 }];
  assert.match(attachmentPolicyError(existing, office('AAAA')), /too large together/);
  assert.equal(attachmentPolicyError([], office('AAAA')), '');
  const clip = { ...office('AAAA'), name: 'c.mp4', kind: 'media', mimeType: 'video/mp4' };
  assert.match(attachmentPolicyError(existing, clip), /too large together\. Keep the total under 20 MB/);
});

test('submission sends Office and PDF attachments as file parts', () => {
  const docx = OFFICE_MIME_BY_EXTENSION.docx;
  const attachments = [
    { id: 1, name: 'a.docx', kind: 'office', mimeType: docx, data: 'UEs=', token: '[File #1: a.docx]' },
    { id: 2, name: 'b.pdf', kind: 'pdf', mimeType: 'application/pdf', data: 'JVBERg==', token: '[PDF #2: b.pdf]' },
  ];
  const { content } = buildSubmissionContent('read [File #1: a.docx] [PDF #2: b.pdf]', attachments);
  assert.deepEqual(content.slice(1), [
    { type: 'file', data: 'UEs=', mimeType: docx, filename: 'a.docx' },
    { type: 'file', data: 'JVBERg==', mimeType: 'application/pdf', filename: 'b.pdf' },
  ]);
});

const ids = () => ({ reservedIds: new Set(), sequence: { current: 1 } });

test('restore returns PDF and Office file parts from the record', () => {
  const docx = OFFICE_MIME_BY_EXTENSION.docx;
  const record = {
    pastedFiles: { 3: { id: 3, filename: 'a.docx', mimeType: docx, data: 'UEs=' } },
    content: [
      { type: 'text', text: 'x' },
      { type: 'file', data: 'JVBERg==', mimeType: 'application/pdf', filename: 'b.pdf' },
      { type: 'file', data: 'AAAA', mimeType: 'video/mp4', filename: 'c.mp4' },
    ],
  };
  const { attachments, text } = restoreAttachmentsFromRecord(
    record,
    'see [File #3: a.docx] and [PDF #4: b.pdf] [File #5: c.mp4]',
    ids()
  );
  assert.deepEqual(
    attachments.map(({ id, kind, mimeType, token }) => ({ id, kind, mimeType, token })),
    [
      { id: 3, kind: 'office', mimeType: docx, token: '[File #3: a.docx]' },
      { id: 4, kind: 'pdf', mimeType: 'application/pdf', token: '[PDF #4: b.pdf]' },
      { id: 5, kind: 'media', mimeType: 'video/mp4', token: '[File #5: c.mp4]' },
    ]
  );
  assert.equal(text, 'see [File #3: a.docx] and [PDF #4: b.pdf] [File #5: c.mp4]');
});

test('restore removes file tokens whose bytes are unavailable but keeps restored text chips', () => {
  const record = { pastedTexts: { 5: { id: 5, text: 'body', filename: 'n.txt', source: 'file' } } };
  const { attachments, text } = restoreAttachmentsFromRecord(
    record,
    'read [PDF #1: gone.pdf] and [File #2: gone.docx] then [File #5: n.txt]',
    ids()
  );
  assert.equal(text, 'read and then [File #5: n.txt]');
  assert.deepEqual(
    attachments.map((attachment) => attachment.kind),
    ['text']
  );
});

test('a message handed back keeps where its files were picked, and any file sent whole', () => {
  const log = { type: 'file', filename: 'server.log', mimeType: 'text/plain', data: 'eHg=' };
  const backup = { type: 'file', filename: 'backup.zip', mimeType: 'application/zip', data: 'UEs=' };
  const { attachments } = restoreAttachmentsFromRecord(
    {
      pastedImages: { 1: { id: 1, content: 'iVBO', mediaType: 'image/png', sourcePath: 'C:/a.png' } },
      pastedTexts: { 2: { id: 2, text: 'hi', source: 'file', filename: 'b.txt', sourcePath: 'C:/b.txt' } },
      content: [
        { type: 'file', filename: 'c.pdf', mimeType: 'application/pdf', data: 'JVBERg==', sourcePath: 'C:/c.pdf' },
        log,
        backup,
      ],
    },
    '[File #2: b.txt] [PDF #3: c.pdf] [File #4: server.log] [File #5: backup.zip]',
    { reservedIds: new Set(), sequence: { current: 1 } }
  );
  assert.deepEqual(
    attachments.map(({ sourcePath, data }) => [sourcePath, data]),
    [
      ['C:/a.png', 'iVBO'],
      ['C:/b.txt', 'hi'],
      ['C:/c.pdf', 'JVBERg=='],
      [undefined, log.data],
      [undefined, backup.data],
    ]
  );
});

test('a prompt handed back gives every attachment under its token, in an empty composer and beside its live chips', () => {
  // What the core answers (`a_prompt_goes_back_with_every_attachment_at_its_place`, tests/over_real_store.rs).
  const text =
    'look\nat [Pasted text #7 +1 lines], [Pasted text #2 +2 lines] please\n\n[PDF #3: r.pdf]\n[File #4: n.md]\n[PDF #6: r.pdf]';
  const image = (id, order) => ({
    id,
    type: 'image',
    mediaType: 'image/png',
    filename: 'a.png',
    content: 'iVBO',
    order,
  });
  const pdf = (data) => ({ type: 'file', data, mimeType: 'application/pdf', filename: 'r.pdf' });
  const record = {
    text,
    pastedImages: { 1: image(1, 0), 5: image(5, 1) },
    pastedTexts: {
      2: { id: 2, source: 'paste', text: 'one\ntwo' },
      4: { id: 4, source: 'file', filename: 'n.md', mimeType: 'text/markdown', text: 'notes' },
      7: { id: 7, source: 'paste', text: 'three' },
    },
    content: [pdf('JVBERi0xLjc='), pdf('JVBERi0xLjQ=')],
  };
  const back = restoreAttachmentsFromRecord(record, text, ids());
  assert.equal(back.text, text);
  assert.deepEqual(
    back.attachments.map(({ id, token, data }) => [id, token, data]),
    [
      [1, '', 'iVBO'],
      [5, '', 'iVBO'],
      [2, '[Pasted text #2 +2 lines]', 'one\ntwo'],
      [4, '[File #4: n.md]', 'notes'],
      [7, '[Pasted text #7 +1 lines]', 'three'],
      [3, '[PDF #3: r.pdf]', 'JVBERi0xLjc='],
      [6, '[PDF #6: r.pdf]', 'JVBERi0xLjQ='],
    ]
  );

  const beside = restoreAttachmentsFromRecord(record, text, {
    reservedIds: new Set([1, 2, 3]),
    sequence: { current: 4 },
  });
  assert.equal(new Set(beside.attachments.map(({ id }) => id)).size, 7);
  // Each place in the text holds the token of the attachment that stood there.
  const at = (data) => beside.attachments.find((attachment) => attachment.data === data).token;
  assert.equal(
    beside.text,
    `look\nat ${at('three')}, ${at('one\ntwo')} please\n\n${at('JVBERi0xLjc=')}\n${at('notes')}\n${at('JVBERi0xLjQ=')}`
  );
});

test('restored drafts fold attachment tokens into chip-only cards and sending restores them', () => {
  const attachments = [
    { id: 3, name: 'a.docx', kind: 'office', mimeType: 'application/pdf', data: 'UEs=', token: '[File #3: a.docx]' },
    { id: 4, name: 'b.pdf', kind: 'pdf', mimeType: 'application/pdf', data: 'JVBERg==', token: '[PDF #4: b.pdf]' },
    { id: 5, name: 'img.png', kind: 'image', mimeType: 'image/png', data: 'iVBO', token: '' },
  ];
  const folded = foldAttachmentTokens('see [File #3: a.docx] and\n[PDF #4: b.pdf]', attachments);
  assert.equal(folded.text, 'see and');
  assert.deepEqual(
    folded.attachments.map((attachment) => attachment.chipOnly === true),
    [true, true, false]
  );
  const { expandedText } = buildSubmissionContent(folded.text, folded.attachments);
  assert.equal(expandedText, 'see and\n[File #3: a.docx]\n[PDF #4: b.pdf]');
  assert.equal(foldAttachmentTokens('plain', attachments).text, 'plain');
  assert.equal(
    foldAttachmentTokens('[PDF #4: b.pdf] vs [PDF #4: b.pdf] and [PDF #9: gone.pdf]', attachments).text,
    'vs and'
  );
});
