import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { registerHooks } from 'node:module';
import React from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  globals: { navigator: { userAgent: 'Electron/41.0' } },
  expose: ['Element', 'HTMLElement', 'Node', 'MutationObserver'],
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
after(restore);
// Breadcrumbs do not need Monaco's browser-only providers (same isolation as editor-external-opening). The pane cell
// reaches the lazy panes too: they draw nothing here.
const LAZY_PANES = `data:text/javascript,${encodeURIComponent(
  [
    'const pane = () => null; const later = async () => {}; const none = () => {};',
    'const deferred = { load: later };',
    'export const editorPaneModule = deferred, terminalPaneModule = deferred, browserPaneModule = deferred;',
    'export const DiffView = pane, TerminalPane = pane, BrowserPane = pane, SideMarkdownPreview = pane;',
    'export const disposeTerminalPane = later, clearTerminalPane = later;',
    'export const prefetchDiffView = later, prefetchTerminalPane = later, prefetchBrowserPane = later, prefetchEditorPane = later;',
    'export const prefetchSurfaceForSelection = none, setEditorChunkFetch = none, scheduleEditorPanePrefetch = none;',
    'export const cancelEditorPanePrefetch = none, _setEditorChunkFetchForTest = none;',
  ].join('\n')
)}`;
const hooks = registerHooks({
  resolve(specifier, context, next) {
    if (specifier === './lazy-widgets') return { url: LAZY_PANES, shortCircuit: true };
    if (specifier === './editor-monaco-providers' || specifier === './monaco-setup' || specifier.endsWith('.css')) {
      return next(new URL('./test-fixtures/editor-opening-deps.mjs', import.meta.url).href, context);
    }
    return next(specifier, context);
  },
});
after(() => hooks.deregister());

const readSource = async (name) => {
  const { readFile } = await import('node:fs/promises');
  return readFile(new URL(name, import.meta.url), 'utf8');
};

test('main tab: breadcrumbs + Save (dirty only) + ⋯ on top', async () => {
  const { renderToStaticMarkup } = await import('react-dom/server');
  const { EditorBreadcrumbs } = await import('./editor-breadcrumbs.tsx');
  const base = {
    projectPath: '/p',
    relPath: 'src/a.ts',
    preview: null,
    saving: false,
    reverting: false,
    cursorLine: 2,
    outline: [],
    onSave() {},
    onRevert() {},
    onOpenAt() {},
    onFocusEditor() {},
    onRevealSymbol() {},
    load: { content: '', binary: false, tooLarge: false, readOnly: false },
  };
  const dirty = renderToStaticMarkup(React.createElement(EditorBreadcrumbs, { ...base, dirty: true }));
  assert.ok(dirty.includes('aria-label="Save"'));
  assert.ok(dirty.includes('dock-header-more'));
  assert.ok(dirty.indexOf('aria-label="Save"') < dirty.indexOf('dock-header-more'));
  const clean = renderToStaticMarkup(React.createElement(EditorBreadcrumbs, { ...base, dirty: false }));
  assert.equal(clean.includes('aria-label="Save"'), false, 'Save only while dirty');
});

test('the main footer is the shared status row, fed by the same chrome, last row, text editors only', async () => {
  const { renderToStaticMarkup } = await import('react-dom/server');
  // Kept as text: EditorPane mounts Monaco, which does not load under Node or jsdom.
  const editor = await readSource('./EditorPane.lazy.tsx');
  assert.match(editor, /import \{ SideFileStatusRow, sideFileHasFooter \} from '\.\/side-file-status-row'/);
  assert.match(editor, /const mainFooter = !onSideChrome && active && sideFileHasFooter\(fileChrome\)/);
  assert.match(editor, /createPortal\(footer, footerSlot\)/);
  // The pane's cell: the Problems panel, the footer slot, then the side dock.
  const { createRoot } = await import('react-dom/client');
  const { act } = await import('react');
  const { PaneWorkspace } = await import('./PaneWorkspace.tsx');
  const { createPaneLeaf } = await import('./pane-layout.ts');
  const leaf = createPaneLeaf({ kind: 'session', id: 's', title: 's' }, 'P');
  const noop = () => {};
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () =>
    root.render(
      React.createElement(PaneWorkspace, {
        workspace: {
          layout: leaf,
          leaves: [leaf],
          restoredFromStorage: true,
          focusedLeaf: leaf,
          focusedLeafId: 'P',
          focusLeaf: noop,
          activateTab: noop,
          setRatio: noop,
        },
        renderActive: () => null,
        renderConversation: () => null,
        onFocusSelection: noop,
        renderProblems: () => React.createElement('section', { 'data-row': 'problems' }),
        renderSideDock: () => React.createElement('aside', { 'data-row': 'dock' }),
      })
    )
  );
  const cell = host.querySelector('.pane-footer-slot').parentElement;
  assert.deepEqual(
    [...cell.children]
      .map((child) => child.dataset.row ?? child.className)
      .filter((row) => /problems|footer|dock/.test(row)),
    ['problems', 'pane-footer-slot', 'dock']
  );
  // An empty slot takes no row; a portalled footer shows (pane-layout.css, as the app loads it).
  const style = document.createElement('style');
  style.textContent = await readSource('./pane-layout.css');
  document.head.append(style);
  const slot = cell.querySelector('.pane-footer-slot');
  assert.equal(window.getComputedStyle(slot).display, 'none');
  slot.append(document.createElement('footer'));
  assert.notEqual(window.getComputedStyle(slot).display, 'none');
  style.remove();
  await act(async () => root.unmount());
  host.remove();
  const { SideFileStatusRow, sideFileHasFooter } = await import('./side-file-status-row.tsx');
  const chrome = {
    editable: true,
    dirty: false,
    saving: false,
    viewToggle: { value: 'source', renderedLabel: 'Preview', onChange() {} },
    problems: { errors: 3, warnings: 1, onToggle() {} },
    cursor: { label: 'Ln 2, Col 1', short: '2:1', onGoto() {} },
    language: 'TypeScript',
  };
  const footer = renderToStaticMarkup(React.createElement(SideFileStatusRow, { chrome }));
  assert.equal(
    footer.includes('view-toggle') || footer.includes('editor-view-switch'),
    false,
    'one switch: in the header'
  );
  for (const part of ['side-file-status-problems', '>3<', '>2:1<', 'TypeScript', 'aria-label="Go to Line/Column"'])
    assert.ok(footer.includes(part), part);
  assert.equal(
    sideFileHasFooter({ editable: false, dirty: false, saving: false }),
    false,
    'previews and binaries have no footer'
  );
  assert.equal(sideFileHasFooter(chrome), true);
});

test('main tab header: Preview | Rich | Source switch, outline toggle and side preview live in the breadcrumb row', async () => {
  const { renderToStaticMarkup } = await import('react-dom/server');
  const { EditorBreadcrumbs } = await import('./editor-breadcrumbs.tsx');
  const base = {
    projectPath: '/p',
    relPath: 'docs/a.md',
    preview: null,
    dirty: false,
    saving: false,
    reverting: false,
    cursorLine: 1,
    outline: [],
    load: { content: '', binary: false, tooLarge: false, readOnly: false },
    onSave() {},
    onRevert() {},
    onOpenAt() {},
    onFocusEditor() {},
    onRevealSymbol() {},
  };
  const radios = (html) =>
    [...html.matchAll(/<button[^>]*aria-checked="(true|false)"[^>]*><span>([^<]*)<\/span><\/button>/g)].map((m) => [
      m[2],
      m[1],
    ]);
  const markdown = renderToStaticMarkup(
    React.createElement(EditorBreadcrumbs, {
      ...base,
      viewControls: {
        viewToggle: { value: 'rich', renderedLabel: 'Preview', modes: ['rendered', 'rich', 'source'], onChange() {} },
        toc: { open: true, onToggle() {} },
      },
    })
  );
  assert.deepEqual(radios(markdown), [
    ['Preview', 'false'],
    ['Rich', 'true'],
    ['Source', 'false'],
  ]);
  assert.ok(markdown.indexOf('editor-view-switch') < markdown.indexOf('editor-breadcrumb-actions'));
  assert.ok(markdown.includes('aria-label="Table of contents"') && markdown.includes('aria-pressed="true"'));
  assert.equal(markdown.includes('Open Preview to the Side'), false, 'side preview is a Source-mode action');
  const source = renderToStaticMarkup(
    React.createElement(EditorBreadcrumbs, {
      ...base,
      viewControls: {
        viewToggle: { value: 'source', renderedLabel: 'Preview', modes: ['rendered', 'rich', 'source'], onChange() {} },
        sideBySide: { onOpen() {} },
      },
    })
  );
  assert.ok(source.includes('aria-label="Open Preview to the Side"'));
  assert.equal(source.includes('Table of contents'), false);
  // SVG / table keep two modes; plain code has no switch at all.
  const table = renderToStaticMarkup(
    React.createElement(EditorBreadcrumbs, {
      ...base,
      relPath: 'd.csv',
      viewControls: {
        viewToggle: { value: 'source', renderedLabel: 'Table', modes: ['rendered', 'source'], onChange() {} },
      },
    })
  );
  assert.deepEqual(radios(table), [
    ['Table', 'false'],
    ['Source', 'true'],
  ]);
  assert.equal(
    renderToStaticMarkup(React.createElement(EditorBreadcrumbs, base)).includes('editor-view-switch'),
    false
  );
});

test('main ⋯ menu holds Reveal, Revert (dirty) and the extra actions; previews add Open in default app', async () => {
  const { renderToStaticMarkup } = await import('react-dom/server');
  const { EditorBreadcrumbs } = await import('./editor-breadcrumbs.tsx');
  const { createRoot } = await import('react-dom/client');
  const { act } = await import('react');
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const picks = [];
  window.mixdogDesktop = { revealFile: async (...args) => picks.push(['reveal', ...args]) };
  await act(async () =>
    root.render(
      React.createElement(EditorBreadcrumbs, {
        projectPath: '/p',
        relPath: 'src/a.ts',
        preview: null,
        dirty: true,
        saving: false,
        reverting: false,
        cursorLine: 1,
        outline: [],
        load: { content: '', binary: false, tooLarge: false, readOnly: false },
        menuActions: [{ id: 'format', label: 'Format Document', onSelect: () => picks.push('format') }],
        onSave() {},
        onRevert: () => picks.push('revert'),
        onOpenAt() {},
        onFocusEditor() {},
        onRevealSymbol() {},
      })
    )
  );
  await act(async () => host.querySelector('.dock-header-more').click());
  // The ⋯ menu is portalled to the document body.
  const menuItems = () => [...host.ownerDocument.querySelectorAll('.dock-header-menu [role="menuitem"]')];
  const items = menuItems().map((node) => node.textContent);
  assert.deepEqual(items, ['Reveal in Explorer', 'Revert File', 'Format Document']);
  await act(async () => menuItems()[2].click());
  assert.deepEqual(picks, ['format']);
  await act(async () => root.unmount());
  host.remove();
  const none = renderToStaticMarkup(
    React.createElement(EditorBreadcrumbs, {
      projectPath: '/p',
      relPath: 'a.ts',
      load: null,
      preview: null,
      dirty: false,
      saving: false,
      reverting: false,
      cursorLine: 1,
      outline: [],
      onSave() {},
      onRevert() {},
      onOpenAt() {},
      onFocusEditor() {},
      onRevealSymbol() {},
    })
  );
  assert.ok(none.includes('dock-header-more'));
});
