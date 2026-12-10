import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { registerHooks } from 'node:module';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  globals: { navigator: { userAgent: 'Electron/41.0' } },
});
after(restore);

// File routing and breadcrumbs do not need Monaco's browser-only providers.
// Keep the production routing and UI real, isolating only editor preloading
// and the unrelated layout-storage constant imported by the pane model.
const hooks = registerHooks({
  resolve(specifier, context, next) {
    if (
      specifier === './editor-monaco-providers' ||
      specifier === './monaco-setup' ||
      specifier === './lazy-widgets' ||
      specifier.endsWith('.css')
    ) {
      return next(new URL('./test-fixtures/editor-opening-deps.mjs', import.meta.url).href, context);
    }
    return next(specifier, context);
  },
});
after(() => hooks.deregister());

const { createRoot } = await import('react-dom/client');
const { useEditorNavigation } = await import('./use-editor-navigation.ts');
const { createNavigationHistory } = await import('./navigation-history.ts');
const { EditorBreadcrumbs } = await import('./editor-breadcrumbs.tsx');
const { DESKTOP_TOAST_EVENT } = await import('./desktop-toasts.tsx');

async function mountNavigation(t, api) {
  window.mixdogDesktop = api;
  const opened = [];
  const tabs = [];
  const current = { value: null };
  const navigationHistory = { current: createNavigationHistory() };
  function Harness() {
    current.value = useEditorNavigation({
      setTabs: (update) => tabs.push(update),
      openSelectionInFocusedPane: (...args) => opened.push(args),
      navigationHistory,
      openSession() {},
      sessionAvailable: () => true,
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return { current, tabs, opened };
}

test('desktop documents, installers and archives launch the default app without tabs, reads or navigation history', async (t) => {
  const external = [];
  const reads = [];
  const view = await mountNavigation(t, {
    openFilePath: async (...args) => external.push(args),
    readProjectFile: async (...args) => reads.push(args),
  });
  for (const rel of ['image.tiff', 'movie.mkv', 'run.exe', 'setup.msi', 'archive.zip']) {
    await act(async () => view.current.value.openFileTab(' C:/Project/demo ', `docs\\${rel}`, undefined, 'grant'));
    assert.deepEqual(external.at(-1), ['C:/Project/demo', `docs/${rel}`, 'grant']);
  }
  assert.equal(external.length, 5);
  assert.deepEqual(reads, []);
  assert.deepEqual(view.tabs, []);
  assert.deepEqual(view.opened, []);
  assert.deepEqual(view.current.value.editorNavigationHistory.current.entries, []);
});

test('a failed external launch reports the error without opening a blank editor', async (t) => {
  const notices = [];
  const receive = (event) => notices.push(event.detail);
  window.addEventListener(DESKTOP_TOAST_EVENT, receive);
  t.after(() => window.removeEventListener(DESKTOP_TOAST_EVENT, receive));
  const view = await mountNavigation(t, {
    openFilePath: async () => {
      throw new Error('No application is associated with this file.');
    },
  });
  await act(async () => view.current.value.openFileTab('C:/Project/demo', 'image.tiff'));
  assert.equal(notices.length, 1);
  assert.equal(notices[0].tone, 'error');
  assert.equal(notices[0].text, 'Unable to open file');
  assert.match(notices[0].details, /No application is associated/);
  assert.deepEqual(view.tabs, []);
  assert.deepEqual(view.opened, []);
});

test('native previews, text and unsafe files retain editor routing without launching apps', async (t) => {
  const external = [];
  const view = await mountNavigation(t, { openFilePath: async (...args) => external.push(args) });
  const names = [
    'image.png',
    'chart.svg',
    'Chart.SVG',
    'report.pdf',
    'audio.mp3',
    'movie.mp4',
    'deck.pptx',
    'legacy.ppt',
    'report.docx',
    'sheet.xlsx',
    'note.md',
    'run.ps1',
    'deck.pptm',
    'data.bin',
  ];
  for (const rel of names) {
    await act(async () => view.current.value.openFileTab('C:/Project/demo', rel));
    assert.equal(view.opened.at(-1)[0].rel, rel);
  }
  assert.deepEqual(external, []);
  assert.equal(view.tabs.length, names.length);
});

test('remote document clicks keep their internal page-viewer tab instead of calling the inert OS bridge', async (t) => {
  const previous = navigator.userAgent;
  navigator.userAgent = 'Mozilla/5.0';
  t.after(() => {
    navigator.userAgent = previous;
  });
  const external = [];
  const view = await mountNavigation(t, { openFilePath: async (...args) => external.push(args) });
  await act(async () => view.current.value.openFileTab('C:/Project/demo', 'deck.pptx'));
  assert.deepEqual(external, []);
  assert.equal(view.tabs.length, 1);
  assert.equal(view.opened[0][0].rel, 'deck.pptx');
});

test('on a paired device the ⋯ menu offers Download / Share, never the host-only default app', async (t) => {
  window.mixdogRemoteServer = 'wss://relay.example';
  window.mixdogDesktop = {};
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    delete window.mixdogRemoteServer;
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () =>
    root.render(
      React.createElement(EditorBreadcrumbs, {
        projectPath: 'C:/Project/demo',
        relPath: 'report.pdf',
        load: { content: '', binary: true, tooLarge: false, mtimeMs: 1, encoding: 'utf8' },
        preview: { kind: 'pdf', mime: 'application/pdf', url: 'blob:x', mtimeMs: 1, size: 1 },
        dirty: false,
        saving: false,
        reverting: false,
        cursorLine: 1,
        outline: [],
        onSave() {},
        onRevert() {},
        onFocusEditor() {},
        onRevealSymbol() {},
      })
    )
  );
  await act(async () => host.querySelector('.dock-header-more').click());
  const labels = [...host.ownerDocument.querySelectorAll('.dock-header-menu [role="menuitem"]')].map(
    (node) => node.textContent
  );
  assert.ok(labels.includes('Download / Share'));
  assert.equal(labels.includes('Open in default app'), false);
});

test('opening a file externally on a paired device downloads it instead of toasting a dead end', async (t) => {
  const notices = [];
  const receive = (event) => notices.push(event.detail);
  window.addEventListener(DESKTOP_TOAST_EVENT, receive);
  window.mixdogRemoteServer = 'wss://relay.example';
  const opened = [];
  window.mixdogDesktop = { openFilePath: async (...args) => opened.push(args) };
  t.after(() => {
    delete window.mixdogRemoteServer;
    window.removeEventListener(DESKTOP_TOAST_EVENT, receive);
  });
  const { openEditorFileExternally } = await import('./editor-external-file.ts');
  await openEditorFileExternally('C:/Project/demo', 'docs/a.zip');
  assert.deepEqual(opened, []);
  // This host serves no downloads: the download path says why, not the old "host computer only" note.
  assert.equal(notices.length, 1);
  assert.equal(notices[0].tone, 'error');
  assert.match(notices[0].text, /Update Mixdog on the PC/);
});

test('the external-open escape stays visible even for a successfully loaded PDF preview', async (t) => {
  const opened = [];
  window.mixdogDesktop = { openFilePath: async (...args) => opened.push(args) };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () =>
    root.render(
      React.createElement(EditorBreadcrumbs, {
        projectPath: 'C:/Project/demo',
        relPath: 'report.pdf',
        accessToken: 'grant',
        load: { content: '', binary: true, tooLarge: false, mtimeMs: 1, encoding: 'utf8' },
        preview: {
          kind: 'pdf',
          mime: 'application/pdf',
          url: 'mixdog-media://preview/token/report.pdf',
          mtimeMs: 1,
          size: 1,
        },
        dirty: false,
        saving: false,
        reverting: false,
        cursorLine: 1,
        outline: [],
        onSave() {},
        onRevert() {},
        onFocusEditor() {},
        onRevealSymbol() {},
      })
    )
  );
  await act(async () => host.querySelector('.dock-header-more').click());
  // The ⋯ menu is portalled to the document body.
  const button = [...host.ownerDocument.querySelectorAll('.dock-header-menu [role="menuitem"]')].find(
    (node) => node.textContent === 'Open in default app'
  );
  assert.ok(button);
  await act(async () => button.click());
  assert.deepEqual(opened, [['C:/Project/demo', 'report.pdf', 'grant']]);
});

test('the side file ↗ leaves the question of asking to the host for every file, a script too large to load included', async (t) => {
  const opened = [];
  window.mixdogDesktop = { openFilePath: async (...args) => opened.push(args) };
  const { useEditorSideChrome } = await import('./use-editor-side-chrome.ts');
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const chrome = { current: null };
  const text = { content: 'print(1)', binary: false, tooLarge: false, mtimeMs: 1, encoding: 'utf8' };
  const image = { kind: 'image', mime: 'image/png', url: 'mixdog-media://preview/t/a.png', mtimeMs: 1, size: 1 };
  function Harness({ relPath, load, preview }) {
    chrome.current = useEditorSideChrome({
      zoomable: false,
      api: window.mixdogDesktop,
      projectPath: 'C:/Project/demo',
      relPath,
      load,
      preview,
      documentPreview: null,
      viewKind: null,
      viewMode: 'source',
      viewSnapshot: null,
      changeViewMode() {},
      tocOpen: false,
      toggleToc() {},
      dirty: false,
      saving: false,
      save: async () => true,
      problemStatus: { errors: 0, warnings: 0 },
      showProblems() {},
      selectionLabel: '',
      cursorPosition: { line: 1, column: 1 },
      languageId: 'python',
      formattingAvailable: false,
      formatDocument() {},
      gotoLine() {},
    });
    return null;
  }
  await act(async () => root.render(React.createElement(Harness, { relPath: 'tool.py', load: text, preview: null })));
  await act(async () => chrome.current.openDefault());
  await act(async () =>
    root.render(React.createElement(Harness, { relPath: 'big.py', load: { ...text, tooLarge: true }, preview: null }))
  );
  await act(async () => chrome.current.openDefault());
  await act(async () => root.render(React.createElement(Harness, { relPath: 'a.png', load: text, preview: image })));
  await act(async () => chrome.current.openDefault());
  assert.deepEqual(opened, [
    ['C:/Project/demo', 'tool.py', undefined, undefined, true],
    ['C:/Project/demo', 'big.py', undefined, undefined, true],
    ['C:/Project/demo', 'a.png', undefined, undefined, true],
  ]);
});
