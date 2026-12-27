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
