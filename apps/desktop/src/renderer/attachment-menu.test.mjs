import assert from 'node:assert/strict';
import test from 'node:test';

import { _runIdleReclaimForTest } from './idle-reclaim.ts';
import { setLinkOpenPlace } from './link-open-place-preference.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { enforceRendererCacheBudget, totalBudgetedChars } from './renderer-cache-budget.ts';
import {
  attachmentMenuItems,
  attachmentOpenings,
  composerAttachmentSource,
  extractFileMarkers,
  fileChipKind,
  registerSentAttachments,
  sentAttachmentData,
  sentFileSource,
  sentPastedTextSource,
} from './attachment-menu.ts';

const all = {
  openInApp: async () => {},
  openLightbox: async () => {},
  openFile: async () => {},
  saveAs: async () => {},
  copyImage: async () => {},
  copyText: async () => {},
};
const ids = (source, actions = all) => attachmentMenuItems(source, actions).map((item) => item.id);

test('extractFileMarkers turns [File #n: name] and [PDF #n: name] tokens into chips', () => {
  const parsed = extractFileMarkers('look [File #2: notes.md] and [PDF #3: a b.pdf] please');
  assert.equal(parsed.text, 'look and please');
  assert.deepEqual(
    parsed.chips.map((chip) => [chip.token, chip.tokenKind, chip.name]),
    [
      ['[File #2: notes.md]', 'File', 'notes.md'],
      ['[PDF #3: a b.pdf]', 'PDF', 'a b.pdf'],
    ]
  );
  assert.deepEqual(extractFileMarkers('plain [File #x]'), { text: 'plain [File #x]', chips: [] });
});

test('fileChipKind falls back to the extension', () => {
  assert.equal(fileChipKind({ token: '', tokenKind: 'PDF', name: 'x' }), 'pdf');
  assert.equal(fileChipKind({ token: '', tokenKind: 'File', name: 'r.DOCX' }), 'office');
  assert.equal(fileChipKind({ token: '', tokenKind: 'File', name: 'r.hwp' }), 'office');
  assert.equal(fileChipKind({ token: '', tokenKind: 'File', name: 'r.HWPX' }), 'office');
  assert.equal(fileChipKind({ token: '', tokenKind: 'File', name: 'a.ts' }), 'text-file');
  assert.equal(fileChipKind({ token: '', tokenKind: 'File', name: 'memo.M4A' }), 'media');
});

test('a sent file is what its stored record says before what its name does', () => {
  const chip = { token: '[File #1: voice note]', tokenKind: 'File', name: 'voice note' };
  const record = (kind, mimeType) => ({ kind, mimeType });
  assert.equal(sentFileSource(chip, 'none', record('file', 'audio/mpeg')).kind, 'media');
  assert.equal(sentFileSource(chip, 'none', record('file', 'application/pdf')).kind, 'pdf');
  assert.equal(sentFileSource(chip, 'none', record('text', 'text/plain')).kind, 'text-file');
  assert.equal(sentFileSource(chip, 'none').kind, 'text-file');
});

test('menu items per attachment kind', () => {
  const png = { kind: 'image', name: 'a.png', dataUrl: 'data:image/png;base64,AA' };
  assert.deepEqual(ids(png), ['open-inside', 'open-default', 'copy-image', 'save']);
  assert.deepEqual(ids({ kind: 'image', name: 'a.png' }), []);
  assert.deepEqual(ids({ kind: 'image-marker', name: 'a.png' }), ['copy-name']);
  assert.deepEqual(ids({ kind: 'pasted-text', name: 'p', text: 'hi' }), [
    'open-inside',
    'open-default',
    'copy-text',
    'save',
  ]);
  assert.deepEqual(ids({ kind: 'pasted-text', name: 'p' }), []);
  assert.deepEqual(ids({ kind: 'text-file', name: 'a.ts', text: 'x' }), [
    'open-inside',
    'open-default',
    'copy-contents',
    'save',
  ]);
  const both = ['open-inside', 'open-default', 'save'];
  assert.deepEqual(ids({ kind: 'pdf', name: 'a.pdf', dataUrl: 'data:application/pdf;base64,AA' }), both);
  assert.deepEqual(ids({ kind: 'office', name: 'a.docx', dataUrl: 'data:x;base64,AA' }), both);
  const labels = attachmentMenuItems(png, all).map((item) => item.label);
  assert.deepEqual(labels, ['Open in Mixdog', 'Open in default app', 'Copy image', 'Save image as…']);
});

test('the mark stands on the opening a press uses: the choice, or the only place that can', (t) => {
  installTestDom(t, { jsdom: { url: 'https://mixdog.test/' } });
  const marked = (source, actions = all) =>
    attachmentMenuItems(source, actions)
      .filter((item) => item.checked)
      .map((item) => item.id);
  const pdf = { kind: 'pdf', name: 'a.pdf', dataUrl: 'data:x;base64,AA' };
  assert.deepEqual(marked(pdf), [], 'the press would ask');
  setLinkOpenPlace('default-app');
  assert.deepEqual(marked(pdf), ['open-default']);
  assert.equal(attachmentOpenings(pdf, all).either, true);
  for (const code of ['a.ts', 'run.sh', 'page.html']) {
    const source = { kind: 'text-file', name: code, text: 'x' };
    assert.deepEqual(marked(source), ['open-inside'], code);
    assert.equal(attachmentOpenings(source, all).either, false, code);
  }
  setLinkOpenPlace('inside');
  assert.deepEqual(marked(pdf), ['open-inside']);
  assert.deepEqual(marked({ kind: 'office', name: 'a.hwp', dataUrl: 'data:x;base64,AA' }), ['open-default']);
  setLinkOpenPlace('default-app');
  for (const name of ['a.xlsm', 'a.docm', 'a.pptm']) {
    const source = { kind: 'office', name, dataUrl: 'data:x;base64,AA' };
    assert.deepEqual(ids(source), ['open-inside', 'save'], name);
    assert.deepEqual(marked(source), ['open-inside'], name);
    assert.equal(attachmentOpenings(source, all).either, false, name);
  }
  assert.ok(
    attachmentMenuItems(pdf, all, false).every((item) => item.checked === undefined),
    'a surface with a press of its own marks nothing'
  );
});

test('a type the app cannot preview opens in the default app alone, and one that app is not handed is only saved', () => {
  assert.deepEqual(ids({ kind: 'office', name: 'a.zip', dataUrl: 'data:x;base64,AA' }), ['save']);
  for (const name of ['a.hwp', 'a.hwpx']) {
    assert.deepEqual(ids({ kind: 'office', name, dataUrl: 'data:x;base64,AA' }), ['open-default', 'save'], name);
  }
  // Sound and video the app plays open in it; the rest go to the OS app, never to the text editor.
  const stored = { sessionId: 's1', id: 'b'.repeat(64) };
  const run = async () => {};
  const withStore = { ...all, openStored: run, openStoredDefault: run, saveStored: run };
  for (const [name, opener] of [
    ['memo.mp3', ['open-inside', 'open-default']],
    ['clip.mp4', ['open-inside', 'open-default']],
    ['clip.avi', ['open-default']],
    ['memo.aiff', ['open-default']],
  ]) {
    assert.deepEqual(ids({ kind: 'media', name, dataUrl: 'data:x;base64,AA' }), [...opener, 'save'], name);
    assert.deepEqual(ids({ kind: 'media', name, stored }, withStore), [...opener, 'save'], name);
  }
  const { openFile, ...remote } = { ...all, deviceSave: true };
  assert.deepEqual(ids({ kind: 'office', name: 'a.zip', dataUrl: 'data:x;base64,AA' }, remote), ['save']);
  assert.deepEqual(ids({ kind: 'text-file', name: 'a.ts', text: 'x' }, remote), [
    'open-inside',
    'copy-contents',
    'save',
  ]);
});

test('every attachment kind has a save item, labelled Download / Share on a paired device', () => {
  const sources = [
    { kind: 'image', name: 'a.png', dataUrl: 'data:x;base64,AA' },
    { kind: 'pasted-text', name: 'p', text: 'hi' },
    { kind: 'text-file', name: 'a.ts', text: 'x' },
    { kind: 'pdf', name: 'a.pdf', dataUrl: 'data:x;base64,AA' },
    { kind: 'office', name: 'a.zip', dataUrl: 'data:x;base64,AA' },
  ];
  for (const source of sources) {
    const desktop = attachmentMenuItems(source, all).find((item) => item.id === 'save');
    const device = attachmentMenuItems(source, { ...all, deviceSave: true }).find((item) => item.id === 'save');
    assert.match(desktop.label, /^Save .* as…$/, source.kind);
    assert.equal(device.label, 'Download / Share', source.kind);
  }
});

test('an attachment stored on the PC opens and saves from that file, ahead of any bytes in this window', async () => {
  const calls = [];
  const stored = { sessionId: 's1', id: 'a'.repeat(64) };
  const actions = {
    ...all,
    openStored: async (ref, name) => void calls.push(['open', ref.id, name]),
    openStoredDefault: async (ref, name) => void calls.push(['open-default', ref.id, name]),
    saveStored: async (ref, name) => void calls.push(['save', ref.id, name]),
    saveAs: async () => void calls.push(['saveAs']),
    openInApp: async () => void calls.push(['openInApp']),
  };
  const select = (source, id) =>
    attachmentMenuItems(source, actions)
      .find((item) => item.id === id)
      ?.onSelect();
  // Bytes the window also holds never win over the host's file.
  const pdf = { kind: 'pdf', name: 'spec.pdf', dataUrl: 'data:application/pdf;base64,AA', stored };
  select(pdf, 'open-inside');
  select(pdf, 'save');
  // No bytes at all (after a restart): the stored file is all there is.
  select({ kind: 'pdf', name: 'spec.pdf', stored }, 'open-inside');
  select({ kind: 'image-marker', name: 'old.png', stored }, 'open-inside');
  // Not previewable: the OS app (desktop only).
  select({ kind: 'office', name: 'plan.hwp', stored }, 'open-default');
  await Promise.resolve();
  assert.deepEqual(calls, [
    ['open', stored.id, 'spec.pdf'],
    ['save', stored.id, 'spec.pdf'],
    ['open', stored.id, 'spec.pdf'],
    ['open', stored.id, 'old.png'],
    ['open-default', stored.id, 'plan.hwp'],
  ]);
  assert.deepEqual(ids({ kind: 'image-marker', name: 'old.png', stored }, actions), [
    'open-inside',
    'open-default',
    'save',
    'copy-name',
  ]);
  // On a paired device the unpreviewable type is only Download / Share.
  const remote = { ...actions, deviceSave: true, openStoredDefault: undefined };
  const items = attachmentMenuItems({ kind: 'office', name: 'plan.hwp', stored }, remote);
  assert.deepEqual(
    items.map((item) => [item.id, item.label]),
    [['save', 'Download / Share']]
  );
  // What Mixdog shows too goes to the device's own app by that same download.
  const shown = attachmentMenuItems(pdf, remote);
  assert.deepEqual(
    shown.map((item) => item.id),
    ['open-inside', 'open-default', 'save']
  );
  calls.length = 0;
  shown[1].onSelect();
  assert.deepEqual(calls, [['save', stored.id, 'spec.pdf']]);
});

test('without a stored file a legacy chip behaves as it did, without errors', () => {
  assert.deepEqual(ids({ kind: 'pdf', name: 'old.pdf' }), []);
  assert.deepEqual(ids({ kind: 'text-file', name: 'old.ts' }), []);
  assert.deepEqual(ids({ kind: 'image-marker', name: 'old.png' }), ['copy-name']);
});

test('Open in Mixdog is omitted when staging is unavailable; images fall back to the lightbox', () => {
  const { openInApp, ...noStage } = all;
  assert.deepEqual(ids({ kind: 'pdf', name: 'a.pdf', dataUrl: 'data:x;base64,AA' }, noStage), ['open-default', 'save']);
  assert.deepEqual(ids({ kind: 'pasted-text', name: 'p', text: 'hi' }, noStage), ['open-default', 'copy-text', 'save']);
  assert.deepEqual(ids({ kind: 'image', name: 'a.png', dataUrl: 'data:x;base64,AA' }, noStage), [
    'open-inside',
    'open-default',
    'copy-image',
    'save',
  ]);
});

test('Open in Mixdog shows an image in the side panel when it can', async () => {
  const calls = [];
  const items = attachmentMenuItems(
    { kind: 'image', name: 'a.png', dataUrl: 'data:x;base64,AA' },
    {
      openInApp: async (_url, name) => void calls.push(['side', name]),
      openLightbox: async () => void calls.push(['lightbox']),
      openFile: async () => void calls.push(['os']),
    }
  );
  items.find((item) => item.id === 'open-inside').onSelect();
  await Promise.resolve();
  assert.deepEqual(calls, [['side', 'a.png']]);
});

test('in-app Open stages the pasted text as pasted-text.txt', async () => {
  const calls = [];
  const items = attachmentMenuItems(
    { kind: 'pasted-text', name: 'p', text: 'hi' },
    { openInApp: async (url, name) => void calls.push([url.startsWith('data:text/plain'), name]) }
  );
  items[0].onSelect();
  await Promise.resolve();
  assert.deepEqual(calls, [[true, 'pasted-text.txt']]);
});
test('items without a backing action are omitted', () => {
  assert.deepEqual(ids({ kind: 'text-file', name: 'a.ts', text: 'x' }, { copyText: all.copyText }), ['copy-contents']);
});

const pending = { id: 1, name: 'n', kind: 'text', mimeType: 'text/plain', data: 'body', token: '[File #1: n]' };

test('composer sources carry pending data', () => {
  assert.deepEqual(composerAttachmentSource(pending), { kind: 'text-file', name: 'n', text: 'body' });
  assert.equal(composerAttachmentSource({ ...pending, source: 'paste' }).kind, 'pasted-text');
});

test('the same token in two messages resolves to each message own data', () => {
  const chip = { token: '[File #1: n]', tokenKind: 'File', name: 'n' };
  registerSentAttachments('msg-a', sentAttachmentData([{ ...pending, data: 'first' }]));
  registerSentAttachments('msg-b', sentAttachmentData([{ ...pending, data: 'second' }]));
  assert.equal(sentFileSource(chip, 'msg-a').text, 'first');
  assert.equal(sentFileSource(chip, 'msg-b').text, 'second');
  const paste = { ...pending, source: 'paste', token: '[Pasted text #1 +1 lines]' };
  registerSentAttachments('msg-a', sentAttachmentData([{ ...paste, data: 'pa' }]));
  registerSentAttachments('msg-b', sentAttachmentData([{ ...paste, data: 'pb' }]));
  assert.equal(sentPastedTextSource(paste.token, 'p', 'msg-a').text, 'pa');
  assert.equal(sentPastedTextSource(paste.token, 'p', 'msg-b').text, 'pb');
});

test('no identity or an unknown identity resolves no data (no token-only fallback)', () => {
  const chip = { token: '[File #1: n]', tokenKind: 'File', name: 'n' };
  registerSentAttachments('msg-c', sentAttachmentData([pending]));
  assert.deepEqual(sentFileSource(chip, undefined), { kind: 'text-file', name: 'n' });
  assert.deepEqual(sentFileSource(chip, 'msg-other'), { kind: 'text-file', name: 'n' });
  assert.equal(sentPastedTextSource('[Pasted text #1 +1 lines]', 'p', 'msg-other').text, undefined);
  assert.deepEqual(ids(sentFileSource(chip, 'msg-other')), []);
});

test('one submission reads nothing registered for another, even under the same token', () => {
  const chip = { token: '[File #5: r.txt]', tokenKind: 'File', name: 'r.txt' };
  registerSentAttachments('sent-1', sentAttachmentData([{ ...pending, token: chip.token, data: 'ok' }]));
  assert.equal(sentFileSource(chip, 'sent-2').text, undefined);
  assert.equal(sentFileSource(chip, 'sent-1').text, 'ok');
});

test('sentAttachmentData skips images and tokenless attachments', () => {
  const image = { ...pending, kind: 'image', token: '' };
  assert.deepEqual(sentAttachmentData([image, { ...pending, token: '' }]), []);
});

test('sent PDF/office attachments count in the shared cache budget and release on trim or idle reclaim', () => {
  const pdf = {
    id: 2,
    name: 'report.pdf',
    kind: 'pdf',
    mimeType: 'application/pdf',
    data: 'A'.repeat(200_000),
    token: '[PDF #1: report.pdf]',
  };
  const chip = { token: pdf.token, tokenKind: 'PDF', name: pdf.name };
  const before = totalBudgetedChars();
  registerSentAttachments('msg-pdf-budget', sentAttachmentData([pdf]));
  assert.ok(totalBudgetedChars() - before >= 200_000, 'sent base64 is counted in the shared renderer cache budget');
  assert.ok(sentFileSource(chip, 'msg-pdf-budget').dataUrl?.includes(pdf.data));

  enforceRendererCacheBudget(0);
  assert.equal(sentFileSource(chip, 'msg-pdf-budget').dataUrl, undefined, 'budget trim drops sent attachment payloads');

  registerSentAttachments('msg-pdf-idle', sentAttachmentData([pdf]));
  assert.ok(sentFileSource(chip, 'msg-pdf-idle').dataUrl);
  _runIdleReclaimForTest();
  assert.equal(
    sentFileSource(chip, 'msg-pdf-idle').dataUrl,
    undefined,
    'idle reclaim releases sent attachment payloads'
  );
});
