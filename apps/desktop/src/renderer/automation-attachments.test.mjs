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
