import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { setImmediate } from 'node:timers/promises';
import React, { act, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';

import { useComposerAttachments } from './use-composer-attachments.ts';
import { useComposerSubmission } from './use-composer-submission.ts';
import { reloadLosesInput } from './unsent-input.ts';
import { MAX_COMPOSER_ATTACHMENTS, MAX_INLINE_FILE_BYTES } from './composer-support.tsx';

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
    heldRef: transitioningRef,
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

const ATTACHABLE = 'You can attach images (PNG, JPEG, GIF, WebP), PDFs, Office files, audio, video and text files.';

test('text waiting behind a recalled prompt would be lost with the page', async (t) => {
  const harness = await mountComposer(t, { draft: 'an earlier prompt' });
  assert.deepEqual(harness.current.historyNavigation.current, { index: 2, seed: 'history' });
  assert.equal(reloadLosesInput(), true);
  harness.current.historyNavigation.current = { index: -1, seed: 'history' };
  assert.equal(reloadLosesInput(), false, 'the walk is back on it: it is the composer’s own text again');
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

const DOCX_MIME = 'application/vnd.openxmlformats-officedocument.wordprocessingml.document';
const XLSM_MIME = 'application/vnd.ms-excel.sheet.macroEnabled.12';

test('Office files, legacy ones too, attach as chip-only file attachments with their MIME types and [File #n] tokens', async (t) => {
  const harness = await mountComposer(t);
  await harness.attach([
    new File(['PK'], 'brief.docx', { type: '' }),
    new File(['PK'], 'macro.xlsm', { type: 'application/octet-stream' }),
    new File(['x'], 'old.doc', { type: '' }),
    new File(['x'], 'sheet.xls', { type: 'application/vnd.ms-excel' }),
    new File(['x'], 'deck.ppt', { type: 'application/octet-stream' }),
  ]);
  assert.deepEqual(
    harness.current.attachments.map(({ name, kind, mimeType, token }) => ({ name, kind, mimeType, token })),
    [
      { name: 'brief.docx', kind: 'office', mimeType: DOCX_MIME, token: '[File #1: brief.docx]' },
      { name: 'macro.xlsm', kind: 'office', mimeType: XLSM_MIME, token: '[File #2: macro.xlsm]' },
      { name: 'old.doc', kind: 'office', mimeType: 'application/msword', token: '[File #3: old.doc]' },
      { name: 'sheet.xls', kind: 'office', mimeType: 'application/vnd.ms-excel', token: '[File #4: sheet.xls]' },
      { name: 'deck.ppt', kind: 'office', mimeType: 'application/vnd.ms-powerpoint', token: '[File #5: deck.ppt]' },
    ]
  );
  assert.ok(harness.current.attachments.every((attachment) => attachment.chipOnly === true));
  assert.ok(!harness.current.draft.includes('[File #'));
  assert.equal(harness.current.attachmentError, '');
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
