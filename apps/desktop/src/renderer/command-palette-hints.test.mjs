// The command palette's shortcut keys show on desktop and are absent on the
// phone surface; rendered, not shape-checked.
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['Node', 'HTMLElement', 'HTMLInputElement', 'Event', 'KeyboardEvent'],
});
after(restore);
globalThis.React = React;

const { createRoot } = await import('react-dom/client');
const { WorkbenchQuickAccess } = await import('./WorkbenchOverlays.tsx');
const { clearActiveEditorDocument, setActiveEditorDocument } = await import('./editor-language-store.ts');

test('command palette shortcut hints show on desktop and are hidden on the phone surface', async (t) => {
  const root = document.documentElement;
  t.after(() => root.removeAttribute('data-mixdog-mobile-tabs'));
  const render = async () => {
    const host = document.createElement('main');
    document.body.append(host);
    const reactRoot = createRoot(host);
    await act(async () =>
      reactRoot.render(
        React.createElement(WorkbenchQuickAccess, {
          mode: 'commands',
          projectPath: 'C:/demo',
          recentFiles: [],
          commands: [{ id: 'x', category: 'View', label: 'Toggle Sidebar', shortcut: 'Ctrl+B', run() {} }],
          onOpenFile() {},
          onClose() {},
        })
      )
    );
    const hints = [...document.querySelectorAll('kbd')].map((node) => node.textContent);
    await act(async () => reactRoot.unmount());
    host.remove();
    return hints;
  };

  assert.deepEqual(await render(), ['Ctrl+B']);
  root.setAttribute('data-mixdog-mobile-tabs', '');
  assert.deepEqual(await render(), []);
});

test('Quick Open # project symbols explains why results are empty when no project editor is open or LSP is unavailable', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(window, 'setTimeout', (...args) => globalThis.setTimeout(...args));
  t.mock.method(window, 'clearTimeout', (id) => globalThis.clearTimeout(id));
  const typeQuery = async (props, query, desktop) => {
    window.mixdogDesktop = desktop;
    const host = document.createElement('main');
    document.body.append(host);
    const reactRoot = createRoot(host);
    await act(async () =>
      reactRoot.render(
        React.createElement(WorkbenchQuickAccess, {
          mode: 'files',
          recentFiles: [],
          commands: [],
          onOpenFile() {},
          onClose() {},
          ...props,
        })
      )
    );
    const input = document.querySelector('.workbench-quick-input input');
    const setValue = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    await act(async () => {
      setValue.call(input, query);
      input.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
    // Past the query's debounce, then a real task for the symbol request's answer.
    await act(async () => void t.mock.timers.tick(180));
    await act(async () => new Promise((resolve) => setImmediate(resolve)));
    const statusText = document.querySelector('.workbench-quick-results')?.textContent || '';
    await act(async () => reactRoot.unmount());
    host.remove();
    delete window.mixdogDesktop;
    return statusText;
  };

  // No project open at all.
  assert.match(await typeQuery({ projectPath: '' }, '#foo', {}), /Open a project to search project symbols\./);

  // An editor is open, but for a DIFFERENT project.
  const otherUri = 'file:///other/a.ts';
  setActiveEditorDocument({ projectPath: 'C:/other', relPath: 'a.ts', uri: otherUri, languageId: 'typescript' });
  t.after(() => clearActiveEditorDocument(otherUri));
  assert.match(
    await typeQuery({ projectPath: 'C:/demo' }, '#foo', { lspRequest: async () => ({ available: true, result: [] }) }),
    /Open a file in this project to search project symbols\./
  );
  clearActiveEditorDocument(otherUri);

  // An editor in THIS project (with trailing-slash spelling difference), but LSP is unavailable.
  const demoUri = 'file:///demo/src/app.ts';
  setActiveEditorDocument({ projectPath: 'C:/demo/', relPath: 'src/app.ts', uri: demoUri, languageId: 'typescript' });
  t.after(() => clearActiveEditorDocument(demoUri));
  const unavailableText = await typeQuery({ projectPath: 'C:/demo' }, '#foo', {
    lspRequest: async () => ({ available: false, result: [], detail: 'tsserver offline' }),
  });
  assert.match(unavailableText, /Project symbols are unavailable\./);
  assert.doesNotMatch(unavailableText, /No project symbols match\./);
  clearActiveEditorDocument(demoUri);
});
