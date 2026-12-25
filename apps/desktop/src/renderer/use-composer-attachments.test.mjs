import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import React, { act, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';

import { useComposerAttachments } from './use-composer-attachments.ts';
import { buildSubmissionContent, useComposerSubmission } from './use-composer-submission.ts';
import { attachmentContextNotice } from './composer-attachments.ts';
import { stashComposerAttachments, takeStashedComposerAttachments } from './composer-draft.ts';
import { localFilesFromPaths, MIXDOG_ABSOLUTE_PATHS_MIME, MIXDOG_PROJECT_PATHS_MIME } from './file-drag.ts';
import { reloadLosesInput } from './unsent-input.ts';
import {
  MAX_COMPOSER_ATTACHMENTS,
  MAX_INLINE_FILE_BASE64_TOTAL,
  MAX_INLINE_FILE_BYTES,
  MAX_INLINE_IMAGE_BASE64_TOTAL,
  MAX_INLINE_TEXT_TOTAL,
  MAX_MEDIA_FILE_BYTES,
  MAX_OFFICE_FILE_BYTES,
  MAX_PDF_FILE_BYTES,
} from './composer-support.tsx';
import { MAX_PROMPT_FILE_BYTES } from '../shared/prompt-limits.ts';

const dom = new JSDOM('<!doctype html><html><body></body></html>', { url: 'https://mixdog.test/' });
const previous = new Map(
  [
    'window',
    'document',
    'navigator',
    'HTMLInputElement',
    'HTMLTextAreaElement',
    'FileReader',
    'IS_REACT_ACT_ENVIRONMENT',
  ].map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)])
);
Object.defineProperty(dom.window.navigator, 'userAgent', { configurable: true, value: 'Electron' });
dom.window.HTMLElement.prototype.attachEvent = () => {};
dom.window.HTMLElement.prototype.detachEvent = () => {};
Object.defineProperties(globalThis, {
  window: { configurable: true, value: dom.window },
  HTMLInputElement: { configurable: true, value: dom.window.HTMLInputElement },
  HTMLTextAreaElement: { configurable: true, value: dom.window.HTMLTextAreaElement },
  document: { configurable: true, value: dom.window.document },
  navigator: { configurable: true, value: dom.window.navigator },
  IS_REACT_ACT_ENVIRONMENT: { configurable: true, value: true },
  FileReader: {
    configurable: true,
    value: class {
      readAsDataURL(blob) {
        void blob.arrayBuffer().then(
          (buffer) => {
            this.result = `data:${blob.type};base64,${Buffer.from(buffer).toString('base64')}`;
            this.onload?.();
          },
          () => this.onerror?.()
        );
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

/** One conversation's composer: its draft, textarea and drop target around the attachments hook. */
function ComposerHarness({ initialDraft = '', hidden = false, submit, showNotice, executeSlash, expose }) {
  const [draft, setDraft] = useState(initialDraft);
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const textarea = useRef(null);
  const historyNavigation = useRef({ index: 2, seed: 'history' });
  const transitioningRef = useRef(false);
  const composingRef = useRef(false);
  const submittingRef = useRef(false);
  const submissionRetryRef = useRef(null);
  const mountedRef = useRef(true);
  const dropTargetRef = useRef(null);
  const [, setSubmitting] = useState(false);
  const [, setSubmissionRecoveryVersion] = useState(0);
  const attachmentsApi = useComposerAttachments({
    draftRef,
    setDraft,
    textarea,
    historyNavigation,
    transitioningRef,
    projectScope: 'C:/Project/demo',
    recoveryScope: 'attachment-fallback',
    submissionRecoveryVersion: 0,
    dropTargetRef,
  });
  const submission = useComposerSubmission({
    turnBusy: false,
    commandBusy: false,
    recoveryScope: 'attachment-fallback',
    textarea,
    draftRef,
    attachmentsRef: attachmentsApi.attachmentsRef,
    pendingLoads: attachmentsApi.pendingLoads,
    transitioningRef,
    composingRef,
    submittingRef,
    submissionRetryRef,
    mountedRef,
    historyNavigation,
    setDraft,
    setSubmitting,
    setSubmissionRecoveryVersion,
    clearNotice() {},
    showNotice: showNotice ?? (() => {}),
    setAttachmentError: attachmentsApi.setAttachmentError,
    refuseAttachment: attachmentsApi.refuseAttachment,
    removeAttachments: attachmentsApi.removeAttachments,
    mergeRestoredAttachments: attachmentsApi.mergeRestoredAttachments,
    restoredAttachments: attachmentsApi.restoredAttachments,
    executeSlash: executeSlash ?? (async () => true),
    rememberPrompt() {},
    submit: submit ?? (async () => true),
    abort: async () => ({}),
  });
  expose({
    draft,
    draftRef,
    textarea,
    historyNavigation,
    transitioningRef,
    ...attachmentsApi,
    send: submission.send,
  });
  return React.createElement(
    'div',
    { ref: dropTargetRef, hidden },
    React.createElement('textarea', { ref: textarea, value: draft, readOnly: true })
  );
}

function mountHost(t) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return { host, root };
}

async function mountComposer(t, { api = {}, draft: initialDraft = '', submit, showNotice, executeSlash } = {}) {
  window.mixdogDesktop = api;
  let current;
  const { host, root } = mountHost(t);
  await act(async () =>
    root.render(
      React.createElement(ComposerHarness, {
        initialDraft,
        submit,
        showNotice,
        executeSlash,
        expose: (value) => {
          current = value;
        },
      })
    )
  );
  return {
    get current() {
      return current;
    },
    attach: (files, sourcePaths) => act(async () => current.attachFiles(files, sourcePaths)),
    async drop(dataTransfer) {
      const event = new dom.window.Event('drop', { bubbles: true, cancelable: true });
      Object.defineProperty(event, 'dataTransfer', { value: dataTransfer });
      await act(async () => {
        host.firstChild.dispatchEvent(event);
        await setImmediate();
      });
      assert.equal(event.defaultPrevented, true);
    },
  };
}

function pathTransfer(paths, projectPath) {
  const mime = projectPath ? MIXDOG_PROJECT_PATHS_MIME : MIXDOG_ABSOLUTE_PATHS_MIME;
  const value = projectPath ? { projectPath, paths } : paths;
  return { types: [mime], getData: (type) => (type === mime ? JSON.stringify(value) : '') };
}

function localApi(paths, readLocalFile) {
  return {
    folderPathForFile: () => '',
    resolveLocalPaths: async () => paths.map((absolutePath) => ({ absolutePath, dir: false })),
    readLocalFile,
  };
}

const ATTACHABLE = 'You can attach images (PNG, JPEG, GIF, WebP), PDFs, Office files, audio, video and text files.';

test('unsupported native selections insert their real quoted path at the selection', async (t) => {
  const file = new File(['<svg/>'], 'pelican_bicycle.svg', { type: 'image/svg+xml' });
  const path = 'C:\\Project\\my art\\pelican_bicycle.svg';
  const harness = await mountComposer(t, {
    api: { folderPathForFile: (selected) => (selected === file ? path : '') },
    draft: 'review old please',
  });
  harness.current.textarea.current.setSelectionRange(7, 10);
  await harness.attach([file]);
  assert.equal(harness.current.draft, `review "${path}"  please`);
  assert.equal(harness.current.draftRef.current, harness.current.draft);
  assert.deepEqual(harness.current.historyNavigation.current, { index: -1, seed: '' });
  assert.equal(harness.current.attachments.length, 0);
  assert.equal(
    harness.current.attachmentError,
    "pelican_bicycle.svg: this file type can't be attached. Its path was added, but the AI can't read this type directly." +
      `\n${ATTACHABLE}`
  );
});

test('text waiting behind a recalled prompt would be lost with the page', async (t) => {
  const harness = await mountComposer(t, { draft: 'an earlier prompt' });
  assert.deepEqual(harness.current.historyNavigation.current, { index: 2, seed: 'history' });
  assert.equal(reloadLosesInput(), true);
  harness.current.historyNavigation.current = { index: -1, seed: 'history' };
  assert.equal(reloadLosesInput(), false, 'the walk is back on it: it is the composer’s own text again');
});

test('native file-item drops fall back without needing a Files transfer entry', async (t) => {
  const file = new File(['<svg/>'], 'pelican.svg', { type: 'image/svg+xml' });
  const path = 'C:/art/pelican.svg';
  const harness = await mountComposer(t, { api: { folderPathForFile: () => path } });
  await harness.drop({
    types: ['image/svg+xml'],
    items: [{ kind: 'file', getAsFile: () => file }],
    files: [],
  });
  assert.equal(harness.current.draft, `${path} `);
  assert.equal(harness.current.attachments.length, 0);
  assert.match(harness.current.attachmentError, /pelican\.svg: this file type can't be attached\. Its path was added/);
});

test('native directories insert only their path without reading or attaching them', async (t) => {
  const folder = new File([], 'folder.png', { type: 'image/png' });
  const path = 'C:/my folders/folder.png';
  const harness = await mountComposer(t, { api: { folderPathForFile: () => path } });
  await harness.drop({
    types: ['Files'],
    items: [{ kind: 'file', getAsFile: () => folder, webkitGetAsEntry: () => ({ isDirectory: true }) }],
    files: [folder],
  });
  assert.equal(harness.current.draft, `"${path}" `);
  assert.equal(harness.current.attachments.length, 0);
  assert.equal(harness.current.attachmentError, '');
});

test('internal directory drops clear an earlier error and insert only the path', async (t) => {
  const path = 'C:/folders/art';
  const harness = await mountComposer(t, {
    api: {
      resolveLocalPaths: async () => [{ absolutePath: path, dir: true }],
      readLocalFile: async () => assert.fail('directories must not be read'),
    },
  });
  await harness.attach([new File(['<svg/>'], 'missing.svg', { type: 'image/svg+xml' })]);
  assert.match(harness.current.attachmentError, /missing\.svg: this file type can't be attached\./);
  assert.doesNotMatch(harness.current.attachmentError, /path was added|unavailable/);
  await harness.drop(pathTransfer([path]));
  assert.equal(harness.current.draft, `${path} `);
  assert.equal(harness.current.attachments.length, 0);
  assert.equal(harness.current.attachmentError, '');
});

test('mixed files retain successful image, PDF and text attachments and every rejected path', async (t) => {
  const files = [
    new File(['png'], 'photo.png', { type: 'image/png' }),
    new File(['<svg/>'], 'vector.svg', { type: 'image/svg+xml' }),
    new File(['%PDF-1.4'], 'report.pdf', { type: 'application/pdf' }),
    new File([new Uint8Array([0, 1, 2])], 'data.bin', { type: 'application/octet-stream' }),
    new File(['notes'], 'notes.txt', { type: 'text/plain' }),
  ];
  const harness = await mountComposer(t, {
    api: { folderPathForFile: (file) => `C:/files/${file.name}` },
  });
  await harness.attach(files);
  assert.deepEqual(
    harness.current.attachments.map(({ name, kind, data }) => ({ name, kind, data })),
    [
      { name: 'photo.png', kind: 'image', data: Buffer.from('png').toString('base64') },
      { name: 'report.pdf', kind: 'pdf', data: Buffer.from('%PDF-1.4').toString('base64') },
      { name: 'data.bin', kind: 'office', data: Buffer.from([0, 1, 2]).toString('base64') },
      { name: 'notes.txt', kind: 'text', data: 'notes' },
    ]
  );
  assert.equal(harness.current.draft.match(/C:\/files\/vector\.svg/g)?.length, 1);
  assert.doesNotMatch(harness.current.draft, /C:\/files\/(?:photo\.png|report\.pdf|data\.bin|notes\.txt)/);
  assert.match(harness.current.attachmentError, /vector\.svg: this file type can't be attached\. Its path was added/);
});

test('files without an accessible local path show the limitation without inventing a path', async (t) => {
  const harness = await mountComposer(t, { draft: 'keep this' });
  await harness.attach([new File(['<svg/>'], 'pelican.svg', { type: 'image/svg+xml' })]);
  assert.equal(harness.current.draft, 'keep this');
  assert.equal(harness.current.attachments.length, 0);
  assert.equal(harness.current.attachmentError, `pelican.svg: this file type can't be attached.\n${ATTACHABLE}`);
});

const DOCX_MIME = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document';
const XLSM_MIME = 'application/vnd.ms-excel.sheet.macroEnabled.12';

test('Office files attach as chip-only file attachments with OOXML MIME types and [File #n] tokens', async (t) => {
  const harness = await mountComposer(t);
  await harness.attach([
    new File(['PK'], 'brief.docx', { type: '' }),
    new File(['PK'], 'macro.xlsm', { type: 'application/octet-stream' }),
  ]);
  assert.deepEqual(
    harness.current.attachments.map(({ name, kind, mimeType, token }) => ({ name, kind, mimeType, token })),
    [
      { name: 'brief.docx', kind: 'office', mimeType: DOCX_MIME, token: '[File #1: brief.docx]' },
      { name: 'macro.xlsm', kind: 'office', mimeType: XLSM_MIME, token: '[File #2: macro.xlsm]' },
    ]
  );
  assert.ok(harness.current.attachments.every((attachment) => attachment.chipOnly === true));
  assert.ok(!harness.current.draft.includes('[File #'));
  assert.equal(harness.current.attachmentError, '');
});

test('legacy Office files attach as Office attachments with their legacy MIME types', async (t) => {
  const harness = await mountComposer(t);
  await harness.attach([
    new File(['x'], 'old.doc', { type: '' }),
    new File(['x'], 'sheet.xls', { type: 'application/vnd.ms-excel' }),
    new File(['x'], 'deck.ppt', { type: 'application/octet-stream' }),
  ]);
  assert.deepEqual(
    harness.current.attachments.map(({ name, kind, mimeType, token }) => ({ name, kind, mimeType, token })),
    [
      { name: 'old.doc', kind: 'office', mimeType: 'application/msword', token: '[File #1: old.doc]' },
      { name: 'sheet.xls', kind: 'office', mimeType: 'application/vnd.ms-excel', token: '[File #2: sheet.xls]' },
      { name: 'deck.ppt', kind: 'office', mimeType: 'application/vnd.ms-powerpoint', token: '[File #3: deck.ppt]' },
    ]
  );
  assert.equal(harness.current.attachmentError, '');
});

test('Hangul documents attach as Office attachments, dropped or pasted, by their own first bytes', async (t) => {
  const harness = await mountComposer(t);
  const OLE = Uint8Array.of(0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1);
  await harness.attach([
    new File([OLE], '보고서.hwp', { type: '' }),
    new File(['PK'], 'form.HWPX', { type: 'application/haansofthwpx' }),
    new File(['HWP Document File V3.00'], 'old.hwp', { type: 'application/octet-stream' }),
  ]);
  assert.deepEqual(
    harness.current.attachments.map(({ name, kind, mimeType, token }) => ({ name, kind, mimeType, token })),
    [
      { name: '보고서.hwp', kind: 'office', mimeType: 'application/x-hwp', token: '[File #1: 보고서.hwp]' },
      { name: 'form.HWPX', kind: 'office', mimeType: 'application/hwp+zip', token: '[File #2: form.HWPX]' },
      { name: 'old.hwp', kind: 'office', mimeType: 'application/x-hwp', token: '[File #3: old.hwp]' },
    ]
  );
  assert.equal(harness.current.attachmentError, '');
  await harness.attach([new File(['<html>'], 'page.hwp')]);
  assert.match(harness.current.attachmentError, /page\.hwp: this file is not a valid Office file\./);
});

test('an empty or octet-stream File.type is inferred from the extension and the filename is kept', async (t) => {
  const harness = await mountComposer(t);
  await harness.attach([
    new File(['PK'], 'Q3 plan.pptx', { type: 'application/octet-stream' }),
    new File(['%PDF-1.7'], 'scan.PDF', { type: '' }),
    new File(['hello'], 'readme.md', { type: 'application/octet-stream' }),
  ]);
  assert.deepEqual(
    harness.current.attachments.map(({ name, kind, mimeType }) => ({ name, kind, mimeType })),
    [
      {
        name: 'Q3 plan.pptx',
        kind: 'office',
        mimeType: 'application/vnd.openxmlformats-officedocument.presentationml.presentation',
      },
      { name: 'scan.PDF', kind: 'pdf', mimeType: 'application/pdf' },
      { name: 'readme.md', kind: 'text', mimeType: 'text/plain' },
    ]
  );
});

test('Office files count toward the attachment limit and the combined file budget', async (t) => {
  const harness = await mountComposer(t, { api: { folderPathForFile: (file) => `C:/o/${file.name}` } });
  await act(async () =>
    harness.current.replaceAttachments([
      {
        id: 1,
        name: 'big.pdf',
        kind: 'pdf',
        mimeType: 'application/pdf',
        data: 'A'.repeat(MAX_INLINE_FILE_BASE64_TOTAL),
        token: '',
      },
    ])
  );
  await harness.attach([new File(['PK'], 'more.pptx'), new File(['ID3'], 'talk.mp3')]);
  assert.equal(harness.current.attachments.length, 1);
  assert.equal(harness.current.attachmentError, '');
  assert.match(harness.current.attachmentInfo, /more\.pptx: too large to attach, so its path was added/);
  assert.ok(harness.current.attachmentInfo.includes(mediaPathLine('talk.mp3')));
  assert.match(harness.current.draft, /C:\/o\/more\.pptx C:\/o\/talk\.mp3/);

  await act(async () =>
    harness.current.replaceAttachments(
      Array.from({ length: MAX_COMPOSER_ATTACHMENTS }, (_, index) => ({
        id: index + 1,
        name: `${index}.docx`,
        kind: 'office',
        mimeType: DOCX_MIME,
        data: 'UEs=',
        token: '',
      }))
    )
  );
  await harness.attach([new File(['PK'], 'extra.docx')]);
  assert.equal(harness.current.attachments.length, MAX_COMPOSER_ATTACHMENTS);
  assert.match(harness.current.attachmentError, /Attach up to 8 items/);
});

const PNG_BYTES = Uint8Array.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13]);

test('empty files and files whose contents are not what their name says are refused with the reason, no path', async (t) => {
  const harness = await mountComposer(t, { api: { folderPathForFile: (file) => `C:/r/${file.name}` } });
  const cases = [
    [new File([], 'empty.xls'), /empty\.xls: the file is empty\./, false],
    [new File([], 'empty.txt', { type: 'text/plain' }), /empty\.txt: the file is empty\./, false],
    [new File([], 'empty.docx'), /empty\.docx: the file is empty\./, false],
    [new File(['<html>'], 'fake.pdf', { type: 'application/pdf' }), /fake\.pdf: this file is not a valid PDF\./, false],
    // The first bytes decide, not the name; a legacy name may hold what other programs export under it.
    [new File(['<html>'], 'page.docx'), /page\.docx: this file is not a valid Office file\./, false],
    [new File([PNG_BYTES], 'photo.xls'), /photo\.xls: this file is not a valid Office file\./, false],
    [new File([PNG_BYTES], 'data.csv'), /data\.csv: this file's contents are not text, so it can't be/, false],
    [new File([PNG_BYTES], 'a.log', { type: 'text/plain' }), /a\.log: this file's contents are not text/, false],
  ];
  for (const [file, message, keepsPath] of cases) {
    const before = harness.current.draft;
    await harness.attach([file]);
    assert.equal(harness.current.attachments.length, 0);
    assert.match(harness.current.attachmentError, message);
    assert.equal(harness.current.draft !== before, keepsPath, file.name);
  }
});

test('text in UTF-16 is decoded, not taken for binary', async (t) => {
  const harness = await mountComposer(t);
  await harness.attach([new File([new Uint8Array([0xff, 0xfe]), Buffer.from('dir 목록', 'utf16le')], 'out.txt')]);
  assert.equal(harness.current.attachmentError, '');
  assert.equal(harness.current.attachments[0].data, 'dir 목록');
});

test('audio and video attach as file chips under their canonical types', async (t) => {
  const harness = await mountComposer(t);
  await harness.attach([
    new File(['ID3'], 'memo.mp3', { type: 'audio/mp3' }),
    new File(['....ftyp'], 'trip.MOV', { type: '' }),
    new File(['....'], 'voice', { type: 'audio/webm;codecs=opus' }),
  ]);
  assert.deepEqual(
    harness.current.attachments.map(({ name, kind, mimeType, token, chipOnly }) => [
      name,
      kind,
      mimeType,
      token,
      chipOnly,
    ]),
    [
      ['memo.mp3', 'media', 'audio/mpeg', '[File #1: memo.mp3]', true],
      ['trip.MOV', 'media', 'video/quicktime', '[File #2: trip.MOV]', true],
      ['voice', 'media', 'audio/webm', '[File #3: voice]', true],
    ]
  );
  assert.equal(harness.current.attachmentError, '');
});

const sizedFile = (name, type, size) => Object.defineProperty(new File(['x'], name, { type }), 'size', { value: size });
const OVERSIZED_FILES = [
  sizedFile('large.png', 'image/png', 12_000_001),
  sizedFile('large.pdf', 'application/pdf', MAX_PDF_FILE_BYTES + 1),
  sizedFile('large.docx', '', MAX_OFFICE_FILE_BYTES + 1),
  sizedFile('large.txt', 'text/plain', MAX_PROMPT_FILE_BYTES + 1),
  sizedFile('large.mp4', 'video/mp4', MAX_MEDIA_FILE_BYTES + 1),
  sizedFile('recording', 'audio/mpeg', MAX_MEDIA_FILE_BYTES + 1),
];
const mediaPathLine = (name) =>
  `${name}: too large to attach, so only its path was added. The AI can't hear or watch it directly.`;

test('oversized files on this computer go by their path, told as information and not as a failure', async (t) => {
  const harness = await mountComposer(t, {
    api: { folderPathForFile: (file) => `C:/large/${file.name}` },
  });
  await harness.attach(OVERSIZED_FILES);
  assert.equal(harness.current.draft, `${OVERSIZED_FILES.map(({ name }) => `C:/large/${name}`).join(' ')} `);
  assert.equal(harness.current.attachments.length, 0);
  assert.equal(harness.current.attachmentError, '');
  const readFromPath = (name) =>
    `${name}: too large to attach, so its path was added. The AI reads the file from that path.`;
  assert.deepEqual(
    harness.current.attachmentInfo.split('\n').sort(),
    [
      ...['large.png', 'large.pdf', 'large.docx', 'large.txt'].map(readFromPath),
      ...['large.mp4', 'recording'].map(mediaPathLine),
    ].sort()
  );
});

for (const [where, api, sourcePath] of [
  ['on this computer', { folderPathForFile: (file) => `C:/files/${file.name}` }, (name) => `C:/files/${name}`],
  ['on a phone', {}, () => undefined],
]) {
  test(`a large text file, an archive and a file of unknown type are cards ${where}`, async (t) => {
    const harness = await mountComposer(t, { api });
    const log = 'x'.repeat(MAX_INLINE_FILE_BYTES + 1);
    await harness.attach([
      new File([log], 'server.log', { type: '' }),
      new File(['PK\u0003\u0004\0'], 'backup.zip', { type: 'application/zip' }),
      new File([new Uint8Array([0, 1])], 'data.bin', { type: '' }),
    ]);
    assert.deepEqual(
      harness.current.attachments.map((chip) => [chip.kind, chip.mimeType, chip.token, chip.sourcePath]),
      [
        ['office', 'text/plain', '[File #1: server.log]', sourcePath('server.log')],
        ['office', 'application/zip', '[File #2: backup.zip]', sourcePath('backup.zip')],
        ['office', 'application/octet-stream', '[File #3: data.bin]', sourcePath('data.bin')],
      ]
    );
    assert.equal(Buffer.from(harness.current.attachments[0].data, 'base64').length, log.length);
    assert.equal(harness.current.draft, '');
    assert.equal(harness.current.attachmentError, '');
    const { content } = buildSubmissionContent('look', harness.current.attachments);
    assert.deepEqual(
      content.slice(1).map(({ type, filename }) => [type, filename]),
      [
        ['file', 'server.log'],
        ['file', 'backup.zip'],
        ['file', 'data.bin'],
      ]
    );
  });
}

test('a chip of a file on this computer keeps where it was picked, and a send tells it for every kind', async (t) => {
  const harness = await mountComposer(t, { api: { folderPathForFile: (file) => `C:/files/${file.name}` } });
  await harness.attach([
    new File(['png'], 'photo.png', { type: 'image/png' }),
    new File(['%PDF-1.4'], 'report.pdf', { type: 'application/pdf' }),
    new File(['notes'], 'notes.txt', { type: 'text/plain' }),
  ]);
  const { content, pastedImages, pastedTexts } = buildSubmissionContent('look', harness.current.attachments);
  assert.deepEqual(
    content.slice(1).map(({ type, sourcePath }) => [type, sourcePath]),
    [
      ['image', 'C:/files/photo.png'],
      ['file', 'C:/files/report.pdf'],
    ]
  );
  assert.equal(Object.values(pastedImages)[0].sourcePath, 'C:/files/photo.png');
  assert.equal(Object.values(pastedTexts)[0].sourcePath, 'C:/files/notes.txt');
});

test('oversized files without a local path keep their size limit as the error', async (t) => {
  const harness = await mountComposer(t, { draft: 'keep this' });
  await harness.attach(OVERSIZED_FILES);
  assert.equal(harness.current.draft, 'keep this');
  assert.equal(harness.current.attachments.length, 0);
  assert.equal(harness.current.attachmentInfo, '');
  assert.match(harness.current.attachmentError, /large\.png: use PNG, JPEG, GIF, or WebP under 12 MB/);
  assert.match(harness.current.attachmentError, /large\.pdf: PDFs must be under 20 MB/);
  assert.match(harness.current.attachmentError, /large\.docx: Office files must be under 20 MB/);
  assert.match(harness.current.attachmentError, /large\.txt: files must be under 20 MB/);
  assert.match(harness.current.attachmentError, /large\.mp4: audio and video files must be under 20 MB/);
});

test('image processing failures preserve both the source path and the failure', async (t) => {
  const harness = await mountComposer(t, {
    api: {
      folderPathForFile: () => 'C:/broken.png',
      invokeCapability: async () => {
        throw new Error('image decoding failed');
      },
    },
  });
  await harness.attach([new File(['bad'], 'broken.png', { type: 'image/png' })]);
  assert.equal(harness.current.draft, 'C:/broken.png ');
  assert.match(harness.current.attachmentError, /image decoding failed/);
});

test('attachment count overflow preserves every remaining file as a path', async (t) => {
  const harness = await mountComposer(t, {
    api: { folderPathForFile: (file) => `C:/files/${file.name}` },
  });
  const files = Array.from(
    { length: MAX_COMPOSER_ATTACHMENTS + 2 },
    (_, index) => new File(['notes'], `${index}.txt`, { type: 'text/plain' })
  );
  await harness.attach(files);
  assert.equal(harness.current.attachments.length, MAX_COMPOSER_ATTACHMENTS);
  for (const file of files.slice(MAX_COMPOSER_ATTACHMENTS)) {
    assert.ok(harness.current.draft.includes(`C:/files/${file.name}`));
  }
  assert.equal(
    harness.current.attachmentError,
    'Attach up to 8 items at a time. Added as paths instead: 8.txt, 9.txt.'
  );
  await harness.attach([new File(['<svg/>'], 'extra.svg', { type: 'image/svg+xml' })]);
  assert.ok(harness.current.draft.includes('C:/files/extra.svg'));
  assert.equal(harness.current.attachments.length, MAX_COMPOSER_ATTACHMENTS);
});

/** `count` videos, and the names of those read. */
function readWatchedVideos(count) {
  const read = [];
  const files = Array.from({ length: count }, (_, index) => {
    const file = new File(['....ftyp'], `${index}.mp4`, { type: 'video/mp4' });
    const bytes = file.arrayBuffer.bind(file);
    file.arrayBuffer = () => {
      read.push(file.name);
      return bytes();
    };
    return file;
  });
  return { files, read };
}

test('files past the count without a local path are named as not attached, and never read', async (t) => {
  const harness = await mountComposer(t, { draft: 'keep this' });
  const { files, read } = readWatchedVideos(MAX_COMPOSER_ATTACHMENTS + 2);
  await harness.attach(files);
  assert.equal(harness.current.attachments.length, MAX_COMPOSER_ATTACHMENTS);
  assert.equal(harness.current.draft, 'keep this');
  assert.equal(harness.current.attachmentError, 'Attach up to 8 items at a time. Not attached: 8.mp4, 9.mp4.');
  assert.deepEqual(
    read,
    files.slice(0, MAX_COMPOSER_ATTACHMENTS).map(({ name }) => name)
  );
});

test('paths dropped past the count, or of files too large to read, stay paths and say why', async (t) => {
  const names = Array.from({ length: MAX_COMPOSER_ATTACHMENTS + 1 }, (_, index) => `${index}.mp3`);
  const read = [];
  const harness = await mountComposer(t, {
    api: {
      folderPathForFile: () => '',
      resolveLocalPaths: async () => [
        { absolutePath: 'C:/m/film.mp4', name: 'film.mp4', dir: false, size: MAX_MEDIA_FILE_BYTES + 1 },
        ...names.map((name) => ({ absolutePath: `C:/m/${name}`, name, dir: false, size: 3 })),
      ],
      readLocalFile: async (path) => {
        read.push(path);
        return { name: path.split('/').pop(), mimeType: 'audio/mpeg', data: Buffer.from('ID3').toString('base64') };
      },
    },
  });
  await harness.drop(pathTransfer(['C:/m']));
  assert.equal(harness.current.attachments.length, MAX_COMPOSER_ATTACHMENTS);
  assert.equal(harness.current.draft, 'C:/m/film.mp4 C:/m/8.mp3 ');
  assert.equal(harness.current.attachmentError, 'Attach up to 8 items at a time. Added as paths instead: 8.mp3.');
  assert.equal(harness.current.attachmentInfo, mediaPathLine('film.mp4'));
  assert.ok(!read.includes('C:/m/film.mp4'));
});

test('aggregate attachment budget rejection also falls back to the path', async (t) => {
  const harness = await mountComposer(t, { api: { folderPathForFile: () => '/tmp/notes.txt' } });
  await act(async () =>
    harness.current.replaceAttachments([
      { id: 1, name: 'existing', kind: 'text', data: 'x'.repeat(MAX_INLINE_TEXT_TOTAL), token: '' },
    ])
  );
  await harness.attach([new File(['more'], 'notes.txt', { type: 'text/plain' })]);
  assert.equal(harness.current.draft, '/tmp/notes.txt ');
  assert.equal(harness.current.attachments.length, 1);
  assert.equal(harness.current.attachmentError, '');
  assert.match(harness.current.attachmentInfo, /notes\.txt: too large to attach, so its path was added/);
});

test('internal absolute drops preserve source paths even for files with identical names', async (t) => {
  const paths = ['C:/first/pelican.svg', 'D:/second/pelican.svg'];
  const harness = await mountComposer(t, {
    api: localApi(paths, async () => ({
      name: 'pelican.svg',
      mimeType: 'image/svg+xml',
      data: Buffer.from('<svg/>').toString('base64'),
    })),
  });
  await harness.drop(pathTransfer(paths));
  assert.equal(harness.current.draft, `${paths.join(' ')} `);
  assert.equal(harness.current.attachments.length, 0);
  assert.match(harness.current.attachmentError, /pelican\.svg: this file type can't be attached\. Its path was added/);
});

test('project SVG drops retain their existing project mention behavior', async (t) => {
  const harness = await mountComposer(t);
  await harness.drop(pathTransfer(['art/pelican.svg'], 'C:/Project/demo'));
  assert.equal(harness.current.draft, '@art/pelican.svg ');
  assert.equal(harness.current.attachmentError, '');
});

test('audio and video dragged from the project tree attach, as pictures do', async (t) => {
  const harness = await mountComposer(t, {
    api: localApi(['C:/Project/demo/clips/a.mp4'], async () => ({
      name: 'a.mp4',
      mimeType: 'video/mp4',
      data: Buffer.from('....ftyp').toString('base64'),
    })),
  });
  await harness.drop(pathTransfer(['clips/a.mp4', 'docs/a.md'], 'C:/Project/demo'));
  assert.equal(harness.current.draft, '@docs/a.md ');
  assert.deepEqual(
    harness.current.attachments.map(({ name, kind }) => [name, kind]),
    [['a.mp4', 'media']]
  );
});

test('a file this device cannot read says so, whatever its type', async (t) => {
  const unreadable = (name) => {
    const file = new File(['x'], name);
    file.arrayBuffer = () => Promise.reject(new Error('NotReadableError'));
    file.slice = () => ({ arrayBuffer: file.arrayBuffer });
    return file;
  };
  const names = ['a.pdf', 'b.docx', 'c.mp4', 'd.txt', 'e.bin'];
  const withPaths = await mountComposer(t, { api: { folderPathForFile: (file) => `C:/${file.name}` } });
  await withPaths.attach(names.map(unreadable));
  assert.deepEqual(
    withPaths.current.attachmentError.split('\n').sort(),
    names.map((name) => `${name}: the file could not be read, so its path was added instead.`)
  );
  assert.equal(withPaths.current.draft, 'C:/a.pdf C:/b.docx C:/c.mp4 C:/d.txt C:/e.bin ');
  const phone = await mountComposer(t, { draft: 'keep this' });
  await phone.attach(names.map(unreadable));
  assert.deepEqual(
    phone.current.attachmentError.split('\n').sort(),
    names.map((name) => `${name}: could not read file.`)
  );
  assert.equal(phone.current.draft, 'keep this');
});

test('read failures preserve the path without losing the original error', async (t) => {
  const paths = ['C:/unreadable.svg'];
  const harness = await mountComposer(t, {
    api: localApi(paths, async () => {
      throw new Error('Permission denied');
    }),
  });
  await harness.drop(pathTransfer(paths));
  assert.equal(harness.current.draft, 'C:/unreadable.svg ');
  assert.match(harness.current.attachmentError, /Permission denied/);
});

test('path resolution failures retain the supplied paths and error', async (t) => {
  const paths = ['C:/unresolved.svg'];
  const harness = await mountComposer(t, {
    api: {
      ...localApi(paths, async () => assert.fail('must not read after resolution fails')),
      resolveLocalPaths: async () => {
        throw new Error('Path resolution failed');
      },
    },
  });
  await harness.drop(pathTransfer(paths));
  assert.equal(harness.current.draft, 'C:/unresolved.svg ');
  assert.match(harness.current.attachmentError, /Path resolution failed/);
});

test('materialization retains exact source identity and paths beyond its read limit', async () => {
  const paths = ['C:/first/file.svg', 'C:/second/file.svg'];
  const api = localApi(paths, async () => ({
    name: 'file.svg',
    mimeType: 'image/svg+xml',
    data: Buffer.from('<svg/>').toString('base64'),
  }));
  const loaded = await localFilesFromPaths(api, paths, 1);
  assert.equal(loaded.files.length, 1);
  assert.equal(loaded.sourcePaths.get(loaded.files[0]), paths[0]);
  assert.deepEqual(loaded.unattachedPaths, [paths[1]]);
  assert.deepEqual(loaded.errors, []);
});

test('cancelled ingestion does not insert fallback paths into a transitioning draft', async (t) => {
  let harness;
  harness = await mountComposer(t, {
    draft: 'unchanged',
    api: {
      folderPathForFile: () => 'C:/cancelled.png',
      invokeCapability: async () => {
        harness.current.transitioningRef.current = true;
        throw new Error('read interrupted');
      },
    },
  });
  await harness.attach([new File(['png'], 'cancelled.png', { type: 'image/png' })]);
  assert.equal(harness.current.draft, 'unchanged');
  assert.equal(harness.current.attachments.length, 0);
  // The user is told the file was not attached instead of it vanishing.
  assert.match(harness.current.attachmentError, /cancelled\.png: not attached/);
});

/** A file whose read stalls until `release()`, standing in for a slow disk,
 *  a large image downscale or a busy main process. */
function delayedFile(content, name, type) {
  const file = new File([content], name, { type });
  const read = file.arrayBuffer.bind(file);
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  file.arrayBuffer = async () => {
    await gate;
    return read();
  };
  return { file, release };
}

test('a slow first paste and a fast second paste both land with distinct ids', async (t) => {
  const harness = await mountComposer(t);
  const slow = delayedFile('slow', 'slow.png', 'image/png');
  let first;
  await act(async () => {
    first = harness.current.attachFiles([slow.file]);
    await setImmediate();
  });
  assert.equal(harness.current.pendingLoads.current, 1);
  await harness.attach([new File(['fast'], 'fast.txt', { type: 'text/plain' })]);
  assert.equal(harness.current.pendingLoads.current, 1);
  await act(async () => {
    slow.release();
    await first;
  });
  assert.equal(harness.current.pendingLoads.current, 0);
  assert.deepEqual(
    harness.current.attachments.map(({ name }) => name),
    ['fast.txt', 'slow.png']
  );
  assert.equal(new Set(harness.current.attachments.map(({ id }) => id)).size, 2);
});

test('a load finishing after the composer switched conversations is reported, not inserted', async (t) => {
  const harness = await mountComposer(t);
  const slow = delayedFile('slow', 'slow.png', 'image/png');
  let load;
  await act(async () => {
    load = harness.current.attachFiles([slow.file]);
    await setImmediate();
  });
  await act(async () => harness.current.resetAttachments());
  assert.equal(harness.current.pendingLoads.current, 0);
  // A load that belongs to the new conversation is not disturbed by the stale one.
  const next = delayedFile('next', 'next.png', 'image/png');
  let nextLoad;
  await act(async () => {
    nextLoad = harness.current.attachFiles([next.file]);
    await setImmediate();
  });
  await act(async () => {
    slow.release();
    await load;
  });
  assert.equal(harness.current.pendingLoads.current, 1);
  assert.equal(harness.current.attachments.length, 0);
  assert.match(harness.current.attachmentError, /slow\.png: not attached/);
  await act(async () => {
    next.release();
    await nextLoad;
  });
  assert.equal(harness.current.pendingLoads.current, 0);
  assert.deepEqual(
    harness.current.attachments.map(({ name }) => name),
    ['next.png']
  );
});

test('a slow IPC read of dropped paths is reported when the conversation switched meanwhile', async (t) => {
  const paths = ['C:/slow/photo.png'];
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const harness = await mountComposer(t, {
    api: localApi(paths, async () => {
      await gate;
      return { name: 'photo.png', mimeType: 'image/png', data: Buffer.from('png').toString('base64') };
    }),
  });
  let drop;
  await act(async () => {
    drop = harness.current.attachLocalPaths(paths);
    await setImmediate();
  });
  assert.equal(harness.current.pendingLoads.current, 1);
  await act(async () => harness.current.resetAttachments());
  await act(async () => {
    release();
    await drop;
  });
  assert.equal(harness.current.attachments.length, 0);
  assert.match(harness.current.attachmentError, /photo\.png: not attached/);
  assert.equal(harness.current.pendingLoads.current, 0);
});

/** A server window's upload bridge. `one.txt`'s chunk waits at the server until `answerFirstChunk()`;
 *  `firstChunkEntered` settles once that chunk has reached it. */
function stagingServer() {
  const calls = [];
  let enterFirstChunk;
  let answerFirstChunk;
  const firstChunkEntered = new Promise((resolve) => {
    enterFirstChunk = resolve;
  });
  const firstChunkAnswered = new Promise((resolve) => {
    answerFirstChunk = resolve;
  });
  const api = {
    connection: { kind: 'ssh' },
    serverUploadBegin: async (name) => {
      calls.push(['begin', name]);
      return { uploadId: name, chunkBytes: 64, inFlightChunks: 1 };
    },
    serverUploadChunk: async (id, offset, bytes) => {
      calls.push(['chunk', id]);
      if (id === 'one.txt') {
        enterFirstChunk();
        await firstChunkAnswered;
      }
      return { received: offset + bytes.length };
    },
    serverUploadCommit: async (id) => {
      calls.push(['commit', id]);
      return { absolutePath: `/srv/staging/${id}`, name: id, dir: false, size: 3, accessToken: 't' };
    },
    serverUploadAbort: async (id) => {
      calls.push(['abort', id]);
      return true;
    },
  };
  return { api, calls, firstChunkEntered, answerFirstChunk };
}

const twoTextFiles = () => [
  new File(['one'], 'one.txt', { type: 'text/plain' }),
  new File(['two'], 'two.txt', { type: 'text/plain' }),
];
const abortedAtFirstChunk = [
  ['begin', 'one.txt'],
  ['chunk', 'one.txt'],
  ['abort', 'one.txt'],
];

/** Conversations each with its own composer, as the desktop keeps them: `show(mounted, shown)` keeps the `mounted`
 *  ones (the shown one, and those retained hidden until evicted) and unmounts the rest. */
function mountConversations(t, api) {
  window.mixdogDesktop = api;
  const composers = {};
  const { root } = mountHost(t);
  const show = (mounted, shown) =>
    act(async () =>
      root.render(
        React.createElement(
          React.Fragment,
          null,
          ...mounted.map((id) =>
            React.createElement(ComposerHarness, {
              key: id,
              hidden: id !== shown,
              expose: (value) => {
                composers[id] = value;
              },
            })
          )
        )
      )
    );
  return { composers, show };
}

test('a server window that switches conversations mid-upload aborts that upload and sends none of the rest', async (t) => {
  const server = stagingServer();
  const harness = await mountComposer(t, { api: server.api });
  let load;
  await act(async () => {
    load = harness.current.attachFiles(twoTextFiles());
    await server.firstChunkEntered;
  });
  await act(async () => harness.current.resetAttachments());
  await act(async () => {
    server.answerFirstChunk();
    await load;
  });
  assert.deepEqual(server.calls, abortedAtFirstChunk);
  assert.equal(harness.current.attachments.length, 0);
  assert.match(harness.current.attachmentError, /one\.txt, two\.txt: not attached/);
});

test('a composer unmounted mid-upload (a draft left, a conversation evicted) aborts that upload and sends none of the rest', async (t) => {
  const server = stagingServer();
  const panes = mountConversations(t, server.api);
  await panes.show(['draft'], 'draft');
  let load;
  await act(async () => {
    load = panes.composers.draft.attachFiles(twoTextFiles());
    await server.firstChunkEntered;
  });
  await panes.show(['b'], 'b');
  await act(async () => {
    server.answerFirstChunk();
    await load;
  });
  assert.deepEqual(server.calls, abortedAtFirstChunk);
});

test('a composer retained while another conversation shows keeps its upload and lands it on the way back', async (t) => {
  const server = stagingServer();
  const panes = mountConversations(t, server.api);
  await panes.show(['a'], 'a');
  let load;
  await act(async () => {
    load = panes.composers.a.attachFiles(twoTextFiles());
    await server.firstChunkEntered;
  });
  await panes.show(['a', 'b'], 'b');
  await panes.show(['a', 'b'], 'a');
  await act(async () => {
    server.answerFirstChunk();
    await load;
  });
  assert.deepEqual(server.calls, [
    ['begin', 'one.txt'],
    ['chunk', 'one.txt'],
    ['commit', 'one.txt'],
    ['begin', 'two.txt'],
    ['chunk', 'two.txt'],
    ['commit', 'two.txt'],
  ]);
  assert.deepEqual(
    panes.composers.a.attachments.map(({ name }) => name),
    ['one.txt', 'two.txt']
  );
});

test('a transition during a slow read reports the dropped file', async (t) => {
  const harness = await mountComposer(t);
  const slow = delayedFile('slow', 'slow.png', 'image/png');
  let load;
  await act(async () => {
    load = harness.current.attachFiles([slow.file]);
    await setImmediate();
  });
  harness.current.transitioningRef.current = true;
  await act(async () => {
    slow.release();
    await load;
  });
  assert.equal(harness.current.attachments.length, 0);
  assert.match(harness.current.attachmentError, /slow\.png: not attached/);
});

/** Zero-delay timers wait for the returned flush; the real setTimeout comes back after the test. */
function holdZeroDelayTimers(t) {
  const realSetTimeout = globalThis.setTimeout;
  const heldTimers = [];
  globalThis.setTimeout = (fn, delay = 0, ...args) => {
    if (delay === 0) {
      heldTimers.push(() => fn(...args));
      return 0;
    }
    return realSetTimeout(fn, delay, ...args);
  };
  t.after(() => {
    globalThis.setTimeout = realSetTimeout;
  });
  return () => {
    while (heldTimers.length) heldTimers.shift()();
  };
}

/** A phone browser composer: images resize on a stub canvas, and each original upload waits in `stageGates`. */
function installPhoneBrowserImages(t) {
  const originalUserAgent = Object.getOwnPropertyDescriptor(dom.window.navigator, 'userAgent');
  const originalCreateElement = dom.window.document.createElement.bind(dom.window.document);
  const previousImage = Object.getOwnPropertyDescriptor(globalThis, 'Image');
  const previousUrl = Object.getOwnPropertyDescriptor(globalThis, 'URL');
  Object.defineProperty(dom.window.navigator, 'userAgent', { configurable: true, value: 'Mozilla/5.0 Mobile' });
  class TestImage {
    naturalWidth = 4_000;
    naturalHeight = 1_000;
    set src(_value) {
      queueMicrotask(() => this.onload?.());
    }
  }
  dom.window.document.createElement = (tagName, options) => {
    if (String(tagName).toLowerCase() !== 'canvas') return originalCreateElement(tagName, options);
    return {
      width: 0,
      height: 0,
      getContext: () => ({ drawImage() {} }),
      toBlob(callback, mimeType) {
        callback(new Blob(['resized'], { type: mimeType }));
      },
    };
  };
  Object.defineProperties(globalThis, {
    Image: { configurable: true, value: TestImage },
    URL: { configurable: true, value: { createObjectURL: () => 'blob:phone', revokeObjectURL() {} } },
  });
  t.after(() => {
    dom.window.document.createElement = originalCreateElement;
    if (originalUserAgent) Object.defineProperty(dom.window.navigator, 'userAgent', originalUserAgent);
    if (previousImage) Object.defineProperty(globalThis, 'Image', previousImage);
    else delete globalThis.Image;
    if (previousUrl) Object.defineProperty(globalThis, 'URL', previousUrl);
    else delete globalThis.URL;
  });
  const stageGates = [];
  const invokeCapability = (request) => {
    if (request.capability === 'stageAttachmentOriginal') {
      const deferred = Promise.withResolvers();
      stageGates.push(deferred);
      return deferred.promise;
    }
    throw new Error(`unexpected capability: ${request.capability}`);
  };
  return { stageGates, invokeCapability };
}

test('multiple images process concurrently, show ready chips immediately, and preserve user order', async (t) => {
  const resizeCalls = [];
  const firstResize = Promise.withResolvers();
  const harness = await mountComposer(t, {
    api: {
      invokeCapability: async (request) => {
        if (request.capability !== 'resizeImage') return { value: {} };
        const filename = request.args[0].filename;
        resizeCalls.push(filename);
        if (filename === 'first.png') {
          await firstResize.promise;
          return { value: { data: Buffer.from('first-resized').toString('base64'), mimeType: 'image/webp' } };
        }
        return { value: { data: Buffer.from('second-resized').toString('base64'), mimeType: 'image/webp' } };
      },
    },
  });
  let load;
  await act(async () => {
    load = harness.current.attachFiles([
      new File(['one'], 'first.png', { type: 'image/png' }),
      new File(['two'], 'second.png', { type: 'image/png' }),
    ]);
    await setImmediate();
  });
  assert.deepEqual(resizeCalls, ['first.png', 'second.png'], 'both resize calls are issued concurrently');
  assert.deepEqual(
    harness.current.attachments.map(({ name }) => name),
    ['second.png'],
    'second chip appears while first resize is still held'
  );
  await act(async () => {
    firstResize.resolve();
    await load;
  });
  assert.deepEqual(
    harness.current.attachments.map(({ name }) => name),
    ['first.png', 'second.png'],
    'final chip order matches the order the user gave'
  );
});

test('remote browser image chip appears while original upload is pending, sends with originalRef, and reports upload failures', async (t) => {
  const ORIGINAL_REF = 'b'.repeat(64);
  const { stageGates, invokeCapability } = installPhoneBrowserImages(t);
  const submitted = [];
  const harness = await mountComposer(t, {
    api: { invokeCapability },
    submit: async (content, options) => {
      submitted.push({ content, options });
      return true;
    },
  });

  // 1. Chip appears immediately while original upload is pending; send waits and includes originalRef.
  await harness.attach([new File(['original-1'], 'phone1.jpg', { type: 'image/jpeg' })]);
  assert.equal(stageGates.length, 1);
  assert.deepEqual(
    harness.current.attachments.map(({ name }) => name),
    ['phone1.jpg']
  );
  assert.equal(harness.current.attachments[0].originalRef, undefined);
  assert.equal(harness.current.pendingLoads.current, 0);

  let sending;
  await act(async () => {
    sending = harness.current.send();
    await setImmediate();
  });
  assert.equal(submitted.length, 0, 'send waits until originalRef upload settles');
  await act(async () => {
    stageGates[0].resolve({ value: { originalRef: ORIGINAL_REF } });
    await sending;
  });
  assert.equal(submitted.length, 1);
  assert.equal(Object.values(submitted[0].options.pastedImages)[0].originalRef, ORIGINAL_REF);

  // 2. A chip sitting in the composer gains its originalRef when the upload settles.
  await harness.attach([new File(['original-2'], 'phone2.jpg', { type: 'image/jpeg' })]);
  assert.equal(harness.current.attachments[0].originalRef, undefined);
  await act(async () => {
    stageGates[1].resolve({ value: { originalRef: ORIGINAL_REF } });
    await setImmediate();
  });
  assert.equal(harness.current.attachments[0].originalRef, ORIGINAL_REF);

  // 3. A failed original upload is reported instead of silently dropped, while keeping the resized chip.
  await harness.attach([new File(['original-3'], 'phone3.jpg', { type: 'image/jpeg' })]);
  await act(async () => {
    stageGates[2].reject(new Error('relay refused original'));
    await setImmediate();
  });
  assert.match(harness.current.attachmentError, /phone3\.jpg: relay refused original/);
  assert.ok(harness.current.attachments.some((item) => item.name === 'phone3.jpg'));
});

test('a server window shows the first chip while the second file upload is still pending', async (t) => {
  const secondEntered = Promise.withResolvers();
  const secondAnswered = Promise.withResolvers();
  const api = {
    connection: { kind: 'ssh' },
    serverUploadBegin: async (name) => ({ uploadId: name, chunkBytes: 64, inFlightChunks: 1 }),
    serverUploadChunk: async (id, offset, bytes) => {
      if (id === 'two.txt') {
        secondEntered.resolve();
        await secondAnswered.promise;
      }
      return { received: offset + bytes.length };
    },
    serverUploadCommit: async (id) => ({
      absolutePath: `/srv/staging/${id}`,
      name: id,
      dir: false,
      size: 3,
      accessToken: 't',
    }),
    serverUploadAbort: async () => true,
  };
  const harness = await mountComposer(t, { api });
  let load;
  await act(async () => {
    load = harness.current.attachFiles(twoTextFiles());
    await secondEntered.promise;
    await setImmediate();
  });
  assert.deepEqual(
    harness.current.attachments.map(({ name }) => name),
    ['one.txt'],
    'first chip is already present while second upload is pending'
  );
  await act(async () => {
    secondAnswered.resolve();
    await load;
  });
  assert.deepEqual(
    harness.current.attachments.map(({ name }) => name),
    ['one.txt', 'two.txt']
  );
});

test('a server window checks a file before uploading it: only what attaches or goes by its path is sent', async (t) => {
  const uploaded = [];
  const harness = await mountComposer(t, {
    draft: 'keep this',
    api: {
      connection: { kind: 'ssh' },
      serverUploadBegin: async (name) => {
        uploaded.push(name);
        return { uploadId: name, chunkBytes: 1024, inFlightChunks: 1 };
      },
      serverUploadChunk: async (_id, offset, bytes) => ({ received: offset + bytes.length }),
      serverUploadCommit: async (id) => ({
        absolutePath: `/srv/${id}`,
        name: id,
        dir: false,
        size: 3,
        accessToken: 't',
      }),
      serverUploadAbort: async () => true,
    },
  });
  await harness.attach([
    new File(['<svg/>'], 'art.svg', { type: 'image/svg+xml' }),
    new File(['<html>'], 'fake.pdf'),
    new File([PNG_BYTES], 'photo.docx'),
    new File([PNG_BYTES], 'photo.txt'),
    new File([], 'empty.md'),
    new File(['x'.repeat(MAX_INLINE_FILE_BYTES + 1)], 'long.log'),
    ...Array.from({ length: MAX_COMPOSER_ATTACHMENTS + 1 }, (_, index) => new File(['ID3'], `${index}.mp3`)),
  ]);
  assert.deepEqual(uploaded, ['long.log', ...Array.from({ length: 7 }, (_, index) => `${index}.mp3`)]);
  assert.equal(harness.current.attachments.length, MAX_COMPOSER_ATTACHMENTS);
  assert.equal(harness.current.draft, 'keep this');
  assert.equal(harness.current.attachments[0].name, 'long.log');
  assert.deepEqual(harness.current.attachmentError.split('\n'), [
    "art.svg: this file type can't be attached.",
    'fake.pdf: this file is not a valid PDF.',
    'photo.docx: this file is not a valid Office file.',
    "photo.txt: this file's contents are not text, so it can't be attached.",
    'empty.md: the file is empty.',
    ATTACHABLE,
    'Attach up to 8 items at a time. Not attached: 7.mp3, 8.mp3.',
  ]);
});

test('PDF is read once, shows its chip while page count is pending, and raises the page-limit notice before sending', async (t) => {
  const flushTimers = holdZeroDelayTimers(t);

  const pdfBytes = '%PDF-1.7\n<< /Type /Pages /Count 40 >>\n';
  const file = new File([pdfBytes], 'manual.pdf', { type: 'application/pdf' });
  let arrayBufferCalls = 0;
  let sliceCalls = 0;
  const origArrayBuffer = file.arrayBuffer.bind(file);
  const origSlice = file.slice.bind(file);
  file.arrayBuffer = () => {
    arrayBufferCalls += 1;
    return origArrayBuffer();
  };
  file.slice = (...args) => {
    sliceCalls += 1;
    return origSlice(...args);
  };

  const events = [];
  const harness = await mountComposer(t, {
    showNotice: (message, tone) => events.push(['notice', tone, message]),
    submit: async () => {
      events.push(['submit']);
      return true;
    },
  });

  await harness.attach([file]);
  assert.equal(arrayBufferCalls, 1, 'PDF is read exactly once');
  assert.equal(sliceCalls, 0, 'PDF header is checked on the single read buffer');
  assert.deepEqual(
    harness.current.attachments.map(({ name, kind }) => ({ name, kind })),
    [{ name: 'manual.pdf', kind: 'pdf' }],
    'PDF chip is present while page count is still pending'
  );
  assert.equal(harness.current.attachments[0].pageCount, undefined);
  assert.ok(harness.current.attachments[0].pendingPageCount);

  // Sending while page count is still pending waits, raises the page-limit notice, then sends.
  let sending;
  await act(async () => {
    sending = harness.current.send();
    await setImmediate();
  });
  assert.deepEqual(events, [], 'send waits for pending PDF page count before submitting');
  await act(async () => {
    flushTimers();
    await sending;
  });
  assert.equal(events.length, 2);
  assert.equal(events[0][0], 'notice');
  assert.equal(events[0][1], 'info');
  assert.match(events[0][2], /about 40 pages/);
  assert.equal(events[1][0], 'submit');

  // When not sent immediately, the chip settles its pageCount so attachmentContextNotice fires.
  const second = new File([pdfBytes], 'manual-2.pdf', { type: 'application/pdf' });
  await harness.attach([second]);
  assert.equal(harness.current.attachments[0].pageCount, undefined);
  await act(async () => {
    flushTimers();
    await setImmediate();
  });
  assert.equal(harness.current.attachments[0].pageCount, 40);
  assert.match(attachmentContextNotice(harness.current.attachments), /about 40 pages/);
});

test('remote browser image removed after Send while its original uploads is neither sent nor reported', async (t) => {
  const { stageGates, invokeCapability } = installPhoneBrowserImages(t);
  const submitted = [];
  const harness = await mountComposer(t, {
    draft: 'keep this text',
    api: { invokeCapability },
    submit: async (content, options) => {
      submitted.push({ content, options });
      return true;
    },
  });

  // 1. Text + image: removing the chip after pressing Send omits the image and silences its upload failure.
  await harness.attach([new File(['original-1'], 'removed.jpg', { type: 'image/jpeg' })]);
  const [firstChip] = harness.current.attachments;
  let sending;
  await act(async () => {
    sending = harness.current.send();
    await setImmediate();
  });
  assert.equal(submitted.length, 0);
  await act(async () => {
    harness.current.removeAttachment(firstChip);
    await sending;
  });
  await act(async () => {
    stageGates[0].reject(new Error('relay refused removed image'));
    await setImmediate();
  });
  assert.equal(submitted.length, 1);
  assert.equal(submitted[0].content, 'keep this text', 'removed image is excluded from sent content');
  assert.equal(submitted[0].options.pastedImages, undefined);
  assert.equal(harness.current.attachmentError, '', 'failed upload for a removed chip is not reported');

  // 2. Image-only draft: removing the only chip while Send waits cancels the send and reports nothing.
  await harness.attach([new File(['original-2'], 'only.jpg', { type: 'image/jpeg' })]);
  const [secondChip] = harness.current.attachments;
  let sendingOnly;
  await act(async () => {
    sendingOnly = harness.current.send();
    await setImmediate();
  });
  await act(async () => {
    harness.current.removeAttachment(secondChip);
    await sendingOnly;
  });
  await act(async () => {
    stageGates[1].reject(new Error('relay refused only image'));
    await setImmediate();
  });
  assert.equal(submitted.length, 1, 'removing the sole chip aborts the empty send');
  assert.equal(harness.current.attachmentError, '');
});

test('with one slot left, a slow earlier file keeps the last slot over a faster later file', async (t) => {
  const firstResize = Promise.withResolvers();
  const harness = await mountComposer(t, {
    api: {
      folderPathForFile: (file) => `C:/shots/${file.name}`,
      invokeCapability: async (request) => {
        if (request.capability !== 'resizeImage') return { value: {} };
        const filename = request.args[0].filename;
        if (filename === 'first.png') await firstResize.promise;
        return { value: { data: Buffer.from(filename).toString('base64'), mimeType: 'image/webp' } };
      },
    },
  });
  await act(async () => {
    harness.current.replaceAttachments(
      Array.from({ length: MAX_COMPOSER_ATTACHMENTS - 1 }, (_, index) => ({
        id: index + 1,
        name: `existing-${index + 1}.txt`,
        kind: 'text',
        mimeType: 'text/plain',
        data: 'x',
        token: '',
      }))
    );
  });

  let load;
  await act(async () => {
    load = harness.current.attachFiles([
      new File(['one'], 'first.png', { type: 'image/png' }),
      new File(['two'], 'second.png', { type: 'image/png' }),
    ]);
    await setImmediate();
  });
  assert.equal(
    harness.current.attachments.length,
    MAX_COMPOSER_ATTACHMENTS - 1,
    'faster second file waits instead of stealing the final slot'
  );
  await act(async () => {
    firstResize.resolve();
    await load;
  });
  assert.equal(harness.current.attachments.length, MAX_COMPOSER_ATTACHMENTS);
  assert.equal(harness.current.attachments.at(-1).name, 'first.png');
  assert.ok(harness.current.draft.includes('C:/shots/second.png'), 'second file falls back to its path');
});

test('aborted SSH upload batch reports its unfinished files as dropped', async (t) => {
  const server = stagingServer();
  const harness = await mountComposer(t, { api: server.api });
  let load;
  await act(async () => {
    load = harness.current.attachFiles(twoTextFiles());
    await server.firstChunkEntered;
  });
  await act(async () => harness.current.resetAttachments());
  await act(async () => {
    server.answerFirstChunk();
    await load;
  });
  assert.deepEqual(server.calls, abortedAtFirstChunk);
  assert.equal(harness.current.attachments.length, 0);
  assert.match(harness.current.attachmentError, /one\.txt, two\.txt: not attached/);
});

test('combined image and PDF/Office budgets refuse later files in user order even when an earlier file is slower', async (t) => {
  // 1. Nine screenshots with a slow first one: the 9th is refused / sent by path.
  const firstShotGate = Promise.withResolvers();
  const shotHarness = await mountComposer(t, {
    api: {
      folderPathForFile: (file) => `C:/shots/${file.name}`,
      invokeCapability: async (request) => {
        if (request.capability !== 'resizeImage') return { value: {} };
        const filename = request.args[0].filename;
        if (filename === 'shot-1.png') await firstShotGate.promise;
        return { value: { data: Buffer.from(filename).toString('base64'), mimeType: 'image/webp' } };
      },
    },
  });
  const nineShots = Array.from(
    { length: MAX_COMPOSER_ATTACHMENTS + 1 },
    (_, i) => new File([`img-${i + 1}`], `shot-${i + 1}.png`, { type: 'image/png' })
  );
  let shotsLoad;
  await act(async () => {
    shotsLoad = shotHarness.current.attachFiles(nineShots);
    await setImmediate();
  });
  await act(async () => {
    firstShotGate.resolve();
    await shotsLoad;
  });
  assert.deepEqual(
    shotHarness.current.attachments.map(({ name }) => name),
    Array.from({ length: MAX_COMPOSER_ATTACHMENTS }, (_, i) => `shot-${i + 1}.png`)
  );
  assert.ok(shotHarness.current.draft.includes('C:/shots/shot-9.png'));

  // 2. Combined image base64 budget: 3 images of 12M each (budget 30M) with slow first -> 3rd goes by path.
  const firstBigImgGate = Promise.withResolvers();
  const bigImagePayload = 'A'.repeat(Math.floor(MAX_INLINE_IMAGE_BASE64_TOTAL * 0.4));
  const imgHarness = await mountComposer(t, {
    api: {
      folderPathForFile: (file) => `C:/imgs/${file.name}`,
      invokeCapability: async (request) => {
        if (request.capability !== 'resizeImage') return { value: {} };
        const filename = request.args[0].filename;
        if (filename === 'img-1.png') await firstBigImgGate.promise;
        return { value: { data: bigImagePayload, mimeType: 'image/webp' } };
      },
    },
  });
  let imgLoad;
  await act(async () => {
    imgLoad = imgHarness.current.attachFiles([
      new File(['1'], 'img-1.png', { type: 'image/png' }),
      new File(['2'], 'img-2.png', { type: 'image/png' }),
      new File(['3'], 'img-3.png', { type: 'image/png' }),
    ]);
    await setImmediate();
  });
  await act(async () => {
    firstBigImgGate.resolve();
    await imgLoad;
  });
  assert.deepEqual(
    imgHarness.current.attachments.map(({ name }) => name),
    ['img-1.png', 'img-2.png']
  );
  assert.ok(imgHarness.current.draft.includes('C:/imgs/img-3.png'));

  // 3. Combined PDF/Office budget: 2 PDFs whose combined base64 exceeds 28M, first delayed -> 2nd goes by path.
  const pdfRawBytes = Math.ceil((MAX_INLINE_FILE_BASE64_TOTAL * 0.55 * 3) / 4);
  const makePdfBytes = () => {
    const buf = new Uint8Array(pdfRawBytes);
    buf.set([0x25, 0x50, 0x44, 0x46, 0x2d, 0x31, 0x2e, 0x37]);
    return buf;
  };
  const slowPdf = new File([makePdfBytes()], 'doc-1.pdf', { type: 'application/pdf' });
  const fastPdf = new File([makePdfBytes()], 'doc-2.pdf', { type: 'application/pdf' });
  const slowPdfGate = Promise.withResolvers();
  const origSlowBuf = slowPdf.arrayBuffer.bind(slowPdf);
  slowPdf.arrayBuffer = async () => {
    await slowPdfGate.promise;
    return origSlowBuf();
  };
  const pdfHarness = await mountComposer(t, {
    api: { folderPathForFile: (file) => `C:/docs/${file.name}` },
  });
  let pdfLoad;
  await act(async () => {
    pdfLoad = pdfHarness.current.attachFiles([slowPdf, fastPdf]);
    await setImmediate();
  });
  assert.equal(pdfHarness.current.attachments.length, 0, 'second PDF waits because combined PDF budget fits only one');
  await act(async () => {
    slowPdfGate.resolve();
    await pdfLoad;
  });
  assert.deepEqual(
    pdfHarness.current.attachments.map(({ name }) => name),
    ['doc-1.pdf']
  );
  assert.ok(pdfHarness.current.draft.includes('C:/docs/doc-2.pdf'));
});

test('a PDF parked across a tab switch finishes counting and raises the over-limit notice on return', async (t) => {
  const flushTimers = holdZeroDelayTimers(t);

  const file = new File(['%PDF-1.7\n<< /Type /Pages /Count 40 >>\n'], 'parked.pdf', { type: 'application/pdf' });
  const harness = await mountComposer(t);

  await harness.attach([file]);
  assert.equal(harness.current.attachments[0].pageCount, undefined);

  // Switch away to another tab while the PDF page count is still pending.
  await act(async () => {
    stashComposerAttachments('tab-a', harness.current.attachmentsRef.current);
    harness.current.resetAttachments();
    harness.current.replaceAttachments([]);
  });
  assert.equal(harness.current.attachments.length, 0);

  // Page count finishes while the chip is parked on tab-a.
  await act(async () => {
    flushTimers();
    await setImmediate();
  });

  // Switch back to tab-a: the restored chip receives its real count and notice.
  await act(async () => {
    const parked = takeStashedComposerAttachments('tab-a');
    harness.current.resetAttachments();
    harness.current.replaceAttachments(parked);
    await setImmediate();
  });
  assert.equal(harness.current.attachments[0].pageCount, 40);
  assert.match(attachmentContextNotice(harness.current.attachments), /about 40 pages/);
});

test('an abandoned failed SSH upload is reported once, not twice', async (t) => {
  // 1. Transition happens before the upload fails: reported once as dropped, not also as upload failed.
  const firstChunkGate = Promise.withResolvers();
  const firstChunkEntered = Promise.withResolvers();
  const harness1 = await mountComposer(t, {
    api: {
      connection: { kind: 'ssh' },
      serverUploadBegin: async (name) => ({ uploadId: name, chunkBytes: 64, inFlightChunks: 1 }),
      serverUploadChunk: async () => {
        firstChunkEntered.resolve();
        await firstChunkGate.promise;
        throw new Error('disk full');
      },
      serverUploadCommit: async () => {
        throw new Error('must not commit');
      },
      serverUploadAbort: async () => true,
    },
  });
  let load1;
  await act(async () => {
    load1 = harness1.current.attachFiles([new File(['one'], 'one.txt', { type: 'text/plain' })]);
    await firstChunkEntered.promise;
  });
  harness1.current.transitioningRef.current = true;
  await act(async () => {
    firstChunkGate.resolve();
    await load1;
  });
  const lines1 = harness1.current.attachmentError.split('\n').filter(Boolean);
  assert.equal(lines1.length, 1, `expected one error line, got: ${harness1.current.attachmentError}`);
  assert.match(lines1[0], /one\.txt: not attached/);

  // 2. First file fails before transition, second is in flight when transition happens: each reported once.
  const secondEntered = Promise.withResolvers();
  const secondGate = Promise.withResolvers();
  const harness2 = await mountComposer(t, {
    api: {
      connection: { kind: 'ssh' },
      serverUploadBegin: async (name) => ({ uploadId: name, chunkBytes: 64, inFlightChunks: 1 }),
      serverUploadChunk: async (id, offset, bytes) => {
        if (id === 'one.txt') throw new Error('disk full');
        secondEntered.resolve();
        await secondGate.promise;
        return { received: offset + bytes.length };
      },
      serverUploadCommit: async (id) => ({
        absolutePath: `/srv/staging/${id}`,
        name: id,
        dir: false,
        size: 3,
        accessToken: 't',
      }),
      serverUploadAbort: async () => true,
    },
  });
  let load2;
  await act(async () => {
    load2 = harness2.current.attachFiles(twoTextFiles());
    await secondEntered.promise;
  });
  harness2.current.transitioningRef.current = true;
  await act(async () => {
    secondGate.resolve();
    await load2;
  });
  const lines2 = harness2.current.attachmentError.split('\n').filter(Boolean);
  assert.equal(lines2.length, 2, `expected one error per file, got: ${harness2.current.attachmentError}`);
  assert.match(lines2[0], /one\.txt: the upload to the server failed: disk full/);
  assert.match(lines2[1], /two\.txt: not attached/);
  assert.doesNotMatch(lines2[1], /one\.txt/, 'already-failed upload is not reported a second time as dropped');
});

test('a refused slash command restores a still-counting PDF chip with its real page count', async (t) => {
  const flushTimers = holdZeroDelayTimers(t);

  // 1. Slash command refuses before the PDF count finishes: restored chip finishes with 40 pages.
  const harness1 = await mountComposer(t, {
    draft: '/compact',
    executeSlash: async () => false,
  });
  await harness1.attach([
    new File(['%PDF-1.7\n<< /Type /Pages /Count 40 >>\n'], 'slash-after.pdf', { type: 'application/pdf' }),
  ]);
  assert.equal(harness1.current.attachments[0].pageCount, undefined);
  await act(async () => {
    await harness1.current.send();
  });
  assert.equal(harness1.current.attachments.length, 1);
  await act(async () => {
    flushTimers();
    await setImmediate();
  });
  assert.equal(harness1.current.attachments[0].pageCount, 40);
  assert.match(attachmentContextNotice(harness1.current.attachments), /about 40 pages/);

  // 2. PDF count finishes while executeSlash is in flight, then slash refuses: restored chip still gets 40 pages.
  const slashGate = Promise.withResolvers();
  const harness2 = await mountComposer(t, {
    draft: '/compact',
    executeSlash: () => slashGate.promise,
  });
  await harness2.attach([
    new File(['%PDF-1.7\n<< /Type /Pages /Count 40 >>\n'], 'slash-during.pdf', { type: 'application/pdf' }),
  ]);
  let sending;
  await act(async () => {
    sending = harness2.current.send();
    await setImmediate();
  });
  assert.equal(harness2.current.attachments.length, 0);
  await act(async () => {
    flushTimers();
    await setImmediate();
  });
  await act(async () => {
    slashGate.resolve(false);
    await sending;
    await setImmediate();
  });
  assert.equal(harness2.current.attachments.length, 1);
  assert.equal(harness2.current.attachments[0].pageCount, 40);
  assert.match(attachmentContextNotice(harness2.current.attachments), /about 40 pages/);
});
