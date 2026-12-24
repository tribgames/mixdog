import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { JSDOM } from 'jsdom';

const dom = new JSDOM('<!doctype html><html><body></body></html>', { url: 'https://mixdog.test/' });
const previous = new Map(
  ['window', 'document', 'FileReader'].map((k) => [k, Object.getOwnPropertyDescriptor(globalThis, k)])
);
Object.defineProperties(globalThis, {
  window: { configurable: true, value: dom.window },
  document: { configurable: true, value: dom.window.document },
  FileReader: {
    configurable: true,
    value: class {
      readAsDataURL(blob) {
        void blob.arrayBuffer().then((buffer) => {
          this.result = `data:${blob.type};base64,${Buffer.from(buffer).toString('base64')}`;
          this.onload?.();
        });
      }
    },
  },
});
after(() => {
  dom.window.close();
  for (const [key, descriptor] of previous) {
    if (descriptor) Object.defineProperty(globalThis, key, descriptor);
    else delete globalThis[key];
  }
});

const { attachmentsFromRecords, readAutomationFiles } = await import('./automation-attachments.tsx');

const DOCX = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document';

test('Office files are stored as kind office with the inferred OOXML MIME type', async () => {
  const file = new File(['PK'], 'brief.docx', { type: 'application/octet-stream' });
  const { attachments, error } = await readAutomationFiles([file], []);
  assert.equal(error, '');
  assert.deepEqual(attachments, [
    { kind: 'office', name: 'brief.docx', mimeType: DOCX, data: Buffer.from('PK').toString('base64') },
  ]);
});

test("audio and video are stored under their kind and canonical type, by the composer's table", async () => {
  const files = [
    new File(['ID3'], 'memo.mp3', { type: 'audio/x-mp3' }),
    new File(['clip'], 'clip.MOV', { type: '' }),
    new File(['voice'], 'voice.webm', { type: 'audio/webm;codecs=opus' }),
  ];
  const { attachments, error } = await readAutomationFiles(files, []);
  assert.equal(error, '');
  const base64 = (text) => Buffer.from(text).toString('base64');
  assert.deepEqual(attachments, [
    { kind: 'audio', name: 'memo.mp3', mimeType: 'audio/mpeg', data: base64('ID3') },
    { kind: 'video', name: 'clip.MOV', mimeType: 'video/quicktime', data: base64('clip') },
    { kind: 'audio', name: 'voice.webm', mimeType: 'audio/webm', data: base64('voice') },
  ]);
  assert.deepEqual(attachmentsFromRecords(attachments), attachments, 'a reopened automation holds them again');
  assert.deepEqual(attachmentsFromRecords([{ kind: 'archive', name: 'a.zip', data: 'UEs=' }]), []);
});

test("an audio or video file over the limit, or a type nothing takes, is refused in the composer's words", async () => {
  const large = Object.defineProperty(new File(['x'], 'film.mp4'), 'size', { value: 20 * 1024 * 1024 + 1 });
  assert.deepEqual(await readAutomationFiles([large], []), {
    attachments: [],
    error: 'film.mp4: audio and video files must be under 20 MB.',
  });
  const held = { kind: 'video', name: 'a.mp4', mimeType: 'video/mp4', data: 'A'.repeat(28_000_000) };
  assert.deepEqual(await readAutomationFiles([new File(['ID3'], 'memo.mp3')], [held]), {
    attachments: [held],
    error: 'Attached images, PDFs, Office files, audio and video are too large together. Keep the total under 20 MB.',
  });
  const { error } = await readAutomationFiles([new File([new Uint8Array([0, 1, 2, 3])], 'a.zip')], []);
  assert.match(error, /^a\.zip: this file type can't be attached\. You can attach images .*audio, video and text/);
});

test('legacy Office files are stored as kind office with their legacy MIME types', async () => {
  const files = [
    new File(['x'], 'a.doc', { type: '' }),
    new File(['x'], 'b.xls', { type: 'application/vnd.ms-excel' }),
    new File(['x'], 'c.ppt', { type: 'application/octet-stream' }),
    new File(['x'], 'd.hwp', { type: '' }),
    new File(['x'], 'e', { type: 'application/vnd.hancom.hwpx' }),
  ];
  const { attachments, error } = await readAutomationFiles(files, []);
  assert.equal(error, '');
  const data = Buffer.from('x').toString('base64');
  assert.deepEqual(attachments, [
    { kind: 'office', name: 'a.doc', mimeType: 'application/msword', data },
    { kind: 'office', name: 'b.xls', mimeType: 'application/vnd.ms-excel', data },
    { kind: 'office', name: 'c.ppt', mimeType: 'application/vnd.ms-powerpoint', data },
    { kind: 'office', name: 'd.hwp', mimeType: 'application/x-hwp', data },
    { kind: 'office', name: 'e', mimeType: 'application/hwp+zip', data },
  ]);
});

test('automation intake rejects empty and fake PDF files and keeps old pdf-kind Office rows', async () => {
  assert.match((await readAutomationFiles([new File([], 'a.docx')], [])).error, /a\.docx: the file is empty/);
  assert.match((await readAutomationFiles([new File([], 'a.xls')], [])).error, /a\.xls: the file is empty/);
  assert.match(
    (await readAutomationFiles([new File(['<html>'], 'a.pdf', { type: 'application/pdf' })], [])).error,
    /not a valid PDF/
  );
  const old = { kind: 'pdf', name: 'old.docx', mimeType: DOCX, data: 'UEs=' };
  assert.deepEqual(attachmentsFromRecords([old, { kind: 'office', name: 'n.xlsx', mimeType: 'x', data: 'UEs=' }]), [
    old,
    { kind: 'office', name: 'n.xlsx', mimeType: 'x', data: 'UEs=' },
  ]);
});

test('files held by reference keep it and their size, and count toward the limits', async () => {
  const reference = (as) => ({ $blobRef: `sha256:${'ab'.repeat(32)}`, as });
  const clip = { kind: 'video', name: 'a.mp4', mimeType: 'video/mp4', size: 21_000_000, data: reference('base64') };
  const note = { kind: 'text', name: 'b.txt', mimeType: 'text/plain', size: 600_000, data: reference('text') };
  assert.deepEqual(attachmentsFromRecords([clip, note]), [clip, note]);
  assert.deepEqual(attachmentsFromRecords([{ ...clip, data: { $blobRef: 'x' } }]), []);
  assert.deepEqual(await readAutomationFiles([new File(['ID3'], 'memo.mp3')], [clip]), {
    attachments: [clip],
    error: 'Attached images, PDFs, Office files, audio and video are too large together. Keep the total under 20 MB.',
  });
  assert.deepEqual(await readAutomationFiles([new File(['more'], 'c.txt')], [note]), {
    attachments: [note],
    error: 'Text attachments are too large together (200 KB max).',
  });
});
