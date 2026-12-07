// Before sending, a large set of attached PDFs shows its page count and token
// estimate and says the files may stay on this computer for the model to read
// page by page.
import assert from 'node:assert/strict';
import test from 'node:test';

import { attachmentContextNotice, pdfPageCount, pdfPageCountAsync } from './composer-attachments.ts';

const latin1 = (text) => Uint8Array.from(Buffer.from(text, 'latin1'));

test('the page tree states the page count; page objects are the fallback', () => {
  const tree = '<< /Type /Pages /Kids [4 0 R 5 0 R] /Count 2 >> << /Type /Pages /Count 37 /Kids [2 0 R] >>';
  assert.equal(pdfPageCount(latin1(`%PDF-1.7\n${tree}`)), 37);
  const pages = '<< /Type /Page /Parent 2 0 R >> << /Type/Page >> << /Type /Pages >>';
  assert.equal(pdfPageCount(latin1(`%PDF-1.7\n${pages}`)), 2);
  assert.equal(pdfPageCount(latin1('%PDF-1.5\n<< /Type /ObjStm /N 40 >>')), 0, 'a compressed tree is not guessed');
});

const pdf = (id, pageCount) => ({
  id,
  name: `scan-${id}.pdf`,
  kind: 'pdf',
  mimeType: 'application/pdf',
  data: 'JVBERi0=',
  token: `[PDF #${id}: scan-${id}.pdf]`,
  chipOnly: true,
  pageCount,
});

test('eight 37-page scans get a notice with their pages and estimate', () => {
  const notice = attachmentContextNotice(Array.from({ length: 8 }, (_, index) => pdf(index + 1, 37)));
  assert.match(notice, /about 296 pages/);
  assert.match(notice, /~464,128 tokens/);
  assert.match(notice, /reads only the pages it needs/);
});

test('a few short PDFs and unknown page counts raise no notice', () => {
  assert.equal(attachmentContextNotice([pdf(1, 10), pdf(2, 12)]), '');
  assert.equal(attachmentContextNotice([pdf(1, 0)]), '');
  assert.equal(attachmentContextNotice([]), '');
});

test('pdfPageCountAsync yields between chunks and matches pdfPageCount across chunk boundaries', async () => {
  const chunk = 256 * 1024;
  // Place `/Type /Pages /Count 42` right across the 256 KiB chunk boundary.
  const pad = ' '.repeat(chunk - 14);
  const treeBytes = latin1(`%PDF-1.7\n${pad}<< /Type /Pages /Count 42 >>\n${' '.repeat(1024)}`);
  let yields = 0;
  const asyncTree = await pdfPageCountAsync(treeBytes, {
    yieldSlice: async () => {
      yields += 1;
    },
  });
  assert.ok(yields >= 2, `expected chunked yields, got ${yields}`);
  assert.equal(asyncTree, 42);
  assert.equal(asyncTree, pdfPageCount(treeBytes));

  // Place `/Type /Pages` so `/Type /Page` ends right on the chunk boundary and `s` starts the next chunk.
  const pagePad = ' '.repeat(chunk - 20);
  const pageBytes = latin1(`%PDF-1.7\n<< /Type /Page >>${pagePad}/Type /Pages << /Type /Page >>`);
  assert.equal(await pdfPageCountAsync(pageBytes, { yieldSlice: async () => {} }), 2);
  assert.equal(pdfPageCount(pageBytes), 2);
});

test('pdfPageCount and pdfPageCountAsync match across /Type /Pages and /Count separated past a chunk boundary', async () => {
  // Separate `/Type /Pages` and `/Count 45` by 300 KiB of `/Kids` entries —
  // well past both the 256 KiB chunk boundary and any 32 KiB overlap window.
  const kids = '10 0 R '.repeat(44_000);
  assert.ok(kids.length > 300 * 1024);
  const pagesFirst = latin1(`%PDF-1.7\n<< /Type /Pages /Kids [ ${kids} ] /Count 45 >>\n`);
  const countFirst = latin1(`%PDF-1.7\n<< /Count 45 /Kids [ ${kids} ] /Type /Pages >>\n`);

  assert.equal(pdfPageCount(pagesFirst), 45);
  assert.equal(await pdfPageCountAsync(pagesFirst, { yieldSlice: async () => {} }), 45);
  assert.equal(pdfPageCount(countFirst), 45);
  assert.equal(await pdfPageCountAsync(countFirst, { yieldSlice: async () => {} }), 45);
  assert.match(
    attachmentContextNotice([pdf(1, await pdfPageCountAsync(pagesFirst, { yieldSlice: async () => {} }))]),
    /about 45 pages/
  );
});
