// Desktop documents use external apps; restored tabs stay inert, while
// remote surfaces keep their page viewer and its conversion-failure escape.
import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  actEnvironment: false,
});
globalThis.requestAnimationFrame = (callback) => {
  callback(0);
  return 1;
};
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const { useEditorFileSession } = await import('./use-editor-file-session.ts');
// Every import resolves before the first test registers: the runner's
// --test-force-exit ends the process once registered tests finish.
const { EditorPaneFileFallback } = await import('./editor-pane-surfaces.tsx');

async function mountSession(api, relPath) {
  window.mixdogDesktop = api;
  const session = { current: null };
  function Harness() {
    const editorRef = useRef(null);
    const syncLspRef = useRef(async () => false);
    session.current = useEditorFileSession({
      editorRef,
      projectPath: 'C:/Project/demo',
      relPath,
      active: true,
      editorSettings: {},
      notifyReady() {},
      onDirty() {},
      syncLspRef,
    });
    return null;
  }
  const host = document.createElement('div');
  document.querySelector('main').append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Harness)));
  return { root, session };
}

function surface(t, electron = false) {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  Object.defineProperty(globalThis, 'navigator', {
    configurable: true,
    value: { userAgent: electron ? 'Electron/41.0' : 'Mozilla/5.0' },
  });
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, 'navigator', previous);
    else delete globalThis.navigator;
  });
}

const renderedPage = (page) => ({
  page,
  width: 1200,
  height: 1697,
  mime: 'image/png',
  base64: `page-${page}`,
});

test('a remote surface opens the document as pages and scrolls on', async (t) => {
  surface(t);
  const requested = [];
  const api = {
    previewDocumentPages: async (_projectPath, _relPath, _accessToken, options) => {
      requested.push([...options.pages]);
      return {
        format: 'docx',
        mtimeMs: 42,
        size: 4096,
        pageCount: 3,
        pages: options.pages.map(renderedPage),
      };
    },
  };
  const { root, session } = await mountSession(api, 'docs/report.docx');
  try {
    assert.deepEqual(requested, [[1]], 'opening costs exactly one page');
    assert.equal(session.current.documentPreview.pageCount, 3);
    assert.equal(session.current.preview, null, 'no PDF viewer is claimed here');
    assert.equal(session.current.load.binary, true, 'the text editor stays out of the way');

    // Pages arriving out of order still read top to bottom.
    await act(async () => session.current.loadDocumentPages([3, 2]));
    assert.deepEqual(
      session.current.documentPreview.pages.map((page) => page.page),
      [1, 2, 3]
    );
    assert.equal(session.current.documentError, '');
  } finally {
    await act(async () => root.unmount());
  }
});

test('desktop Office tabs render pages in-app without launching an OS app', async (t) => {
  surface(t, true);
  const requested = [];
  const launched = [];
  const api = {
    previewDocumentPages: async (_projectPath, _relPath, _accessToken, options) => {
      requested.push([...options.pages]);
      return { format: 'pptx', mtimeMs: 5, size: 10, pageCount: 2, pages: options.pages.map(renderedPage) };
    },
    openFilePath: async () => launched.push('launch'),
    openLocalFile: async () => launched.push('launch'),
  };
  const { root, session } = await mountSession(api, 'docs/deck.pptx');
  try {
    assert.deepEqual(requested, [[1]]);
    assert.deepEqual(launched, []);
    assert.equal(session.current.documentPreview.pageCount, 2);
    assert.equal(session.current.documentError, '');
  } finally {
    await act(async () => root.unmount());
  }
});

const revisionOf =
  (mtimeMs, size, pageCount = 3) =>
  (options) => ({
    format: 'docx',
    mtimeMs,
    size,
    pageCount,
    pages: options.pages.map(renderedPage),
  });

test('a page result of another revision replaces the preview instead of mixing with it', async (t) => {
  surface(t, true);
  let serve = revisionOf(1, 10);
  const api = { previewDocumentPages: async (_p, _r, _a, options) => serve(options) };
  const { root, session } = await mountSession(api, 'docs/report.docx');
  try {
    assert.deepEqual(
      session.current.documentPreview.pages.map((p) => p.page),
      [1]
    );
    serve = revisionOf(2, 10, 5);
    await act(async () => session.current.loadDocumentPages([2]));
    const preview = session.current.documentPreview;
    assert.equal(preview.mtimeMs, 2);
    assert.equal(preview.pageCount, 5);
    assert.deepEqual(
      preview.pages.map((p) => p.page),
      [2],
      'page 1 of the old revision is dropped'
    );
    serve = revisionOf(2, 11, 5);
    await act(async () => session.current.loadDocumentPages([3]));
    assert.equal(session.current.documentPreview.size, 11, 'a changed size is a new revision too');
    assert.deepEqual(
      session.current.documentPreview.pages.map((p) => p.page),
      [3]
    );
  } finally {
    await act(async () => root.unmount());
  }
});

test('a failed batch keeps the pages that arrived and Retry re-requests just that batch', async (t) => {
  surface(t, true);
  let fail = false;
  const requests = [];
  const api = {
    previewDocumentPages: async (_p, _r, _a, options) => {
      requests.push([...options.pages]);
      if (fail) throw new Error('rasterizer crashed');
      return revisionOf(1, 10)(options);
    },
  };
  const { root, session } = await mountSession(api, 'docs/report.docx');
  try {
    await act(async () => session.current.loadDocumentPages([2]));
    fail = true;
    await act(async () => session.current.loadDocumentPages([3, 4]));
    assert.deepEqual(
      session.current.documentPreview.pages.map((p) => p.page),
      [1, 2],
      'earlier pages stay'
    );
    assert.equal(session.current.documentError, '', 'a page failure is not a document failure');
    assert.deepEqual(Object.keys(session.current.documentPageErrors), ['3', '4']);
    assert.deepEqual(session.current.documentPageErrors[3].batch, [3, 4]);
    assert.match(session.current.documentPageErrors[3].message, /rasterizer crashed/);

    fail = false;
    const { batch } = session.current.documentPageErrors[3];
    await act(async () => session.current.loadDocumentPages(batch));
    assert.deepEqual(requests.at(-1), [3, 4]);
    assert.deepEqual(session.current.documentPageErrors, {});
    assert.deepEqual(
      session.current.documentPreview.pages.map((p) => p.page),
      [1, 2, 3, 4]
    );
  } finally {
    await act(async () => root.unmount());
  }
});

// ---- Office preview: "Install LibreOffice" in the failure note ----
async function mountFallback(api, relPath, { active = true } = {}) {
  window.mixdogDesktop = api;
  let setActive = () => {};
  function Harness() {
    const [paneActive, setPaneActive] = React.useState(active);
    setActive = setPaneActive;
    const editorRef = useRef(null);
    const syncLspRef = useRef(async () => false);
    const session = useEditorFileSession({
      editorRef,
      projectPath: 'C:/Project/demo',
      relPath,
      active: true,
      editorSettings: {},
      notifyReady() {},
      onDirty() {},
      syncLspRef,
    });
    if (session.documentPreview) return React.createElement('p', { id: 'pages' }, 'pages');
    if (!session.load) return null;
    return React.createElement(EditorPaneFileFallback, {
      breadcrumbs: null,
      load: session.load,
      note: session.documentError,
      officeMissing: session.documentOfficeMissing,
      password: session.documentPassword
        ? {
            ...session.documentPassword,
            onSubmit: session.unlockDocument,
            onCancel: session.cancelDocumentPassword,
          }
        : undefined,
      active: paneActive,
      onRetry: session.documentError ? session.reload : undefined,
      onOpen() {},
    });
  }
  const host = document.createElement('div');
  document.querySelector('main').append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Harness)));
  return { root, host, activate: (next) => act(async () => setActive(next)) };
}

const buttons = (host) => [...host.querySelectorAll('.editor-pane-notice-actions button')];

// ---- Password-protected documents ----
function protectedApi(password) {
  const requests = [];
  const api = {
    previewDocumentPages: async (_p, _r, _a, options) => {
      requests.push(options);
      // As the IPC rejection arrives: Electron's prefix, then the runtime's coded text.
      if (!options.password) {
        throw new Error(
          "Error invoking remote method 'mixdog:preview-document-pages': Error: This file is password-protected and can't be previewed. (OFFICE_PREVIEW_PASSWORD_PROTECTED)"
        );
      }
      if (options.password !== password) {
        throw new Error(
          "Error invoking remote method 'mixdog:preview-document-pages': Error: That password didn't work. (OFFICE_PREVIEW_WRONG_PASSWORD)"
        );
      }
      return { format: 'docx', mtimeMs: 1, size: 1, pageCount: 1, pages: options.pages.map(renderedPage) };
    },
    libreOfficeStatus: async () => ({ installed: true }),
    readProjectFile: async () => ({ content: '', mtimeMs: 11, binary: true, tooLarge: false, encoding: 'utf8' }),
    readEditorBackup: async () => null,
  };
  return { api, requests };
}

const passwordField = (host) => host.querySelector('.editor-pane-password input[type="password"]');
const buttonNamed = (host, name) => buttons(host).find((button) => button.textContent.trim() === name);

async function typeAndSubmit(host, value) {
  const input = passwordField(host);
  const setValue = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
  // react-dom loaded before this file's DOM existed, so it watches text fields
  // the no-input-event way: a focused field whose value changed by a key.
  await act(async () => {
    input.dispatchEvent(new window.FocusEvent('focusin', { bubbles: true }));
    setValue.call(input, value);
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
    input.dispatchEvent(new window.KeyboardEvent('keyup', { bubbles: true }));
  });
  assert.equal(buttonNamed(host, 'Open').disabled, false, 'a typed password can be submitted');
  await act(async () => buttonNamed(host, 'Open').click());
}

test('a protected document asks for its password, says when one is wrong, and opens with the right one', async (t) => {
  surface(t, true);
  const { api, requests } = protectedApi('Correct horse');
  const { root, host } = await mountFallback(api, 'docs/secret.docx');
  try {
    assert.ok(passwordField(host), 'the protected failure shows a password field');
    assert.match(host.textContent, /This file is password-protected\. Enter its password to preview it\./);
    assert.equal(buttonNamed(host, 'Retry'), undefined, 'Open replaces Retry while the question is open');
    assert.equal(buttonNamed(host, 'Open').disabled, true, 'nothing to submit yet');
    assert.deepEqual(requests, [{ pages: [1] }], 'the first request carries no password');

    await typeAndSubmit(host, 'wrong guess');
    assert.deepEqual(requests[1], { pages: [1], password: 'wrong guess' }, 'submitting re-requests with the password');
    assert.match(host.textContent, /That password didn't work\./);
    assert.ok(passwordField(host), 'the field stays for another try');
    assert.equal(passwordField(host).value, '', 'the field does not keep the password');
    assert.equal(host.querySelector('#pages'), null);

    await typeAndSubmit(host, 'Correct horse');
    assert.deepEqual(requests[2], { pages: [1], password: 'Correct horse' });
    assert.ok(host.querySelector('#pages'), 'the right password opens the preview');
  } finally {
    await act(async () => root.unmount());
  }
});
