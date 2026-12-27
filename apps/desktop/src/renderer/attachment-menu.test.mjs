import assert from 'node:assert/strict';
import test from 'node:test';

import {
  attachmentMenuItems,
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

const pending = { id: 1, name: 'n', kind: 'text', mimeType: 'text/plain', data: 'body', token: '[File #1: n]' };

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
