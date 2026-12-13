import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { window, document, root, restore } = installTestDom(null, {
  html: '<!doctype html><html><body><div id="root"></div></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  globals: { navigator: { userAgent: 'Electron/43.0.0' } },
  rootId: 'root',
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'Event', 'CustomEvent'],
});

test.after(() => restore());

const { _resetBootWarmupForTest, armBootWarmup } = await import('./boot-warmup.ts');
const { _setChunkFilesForTest } = await import('./chunk-prefetch.ts');
const { browserPaneModule, editorPaneModule, terminalPaneModule } = await import('./lazy-widgets.ts');
const { studioViewModule } = await import('./studio-loader.ts');
const { navigationKey } = await import('./text-format.ts');
const { useAppModuleWarmup, useAppWorkspaceWarmup } = await import('./use-app-boot.ts');

test('restored tabs behind the shown one, and the goal capsule, are downloaded at boot, never evaluated', async (t) => {
  window.mixdogDesktop = { readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: null })) };
  const shown = { kind: 'new', draftId: 'd1' };
  const behind = [
    { kind: 'file', project: 'C:/repo', rel: 'a.ts' },
    { kind: 'diff', project: 'C:/repo', rel: 'a.ts' },
    { kind: 'terminal', id: 't1' },
    { kind: 'browser', id: 'b1' },
    { kind: 'studio', id: 'st1' },
  ];
  const workspace = {
    focusedLeafId: 'L1',
    leaves: [{ type: 'leaf', id: 'L1', tabs: [shown, ...behind], activeKey: navigationKey(shown) }],
  };
  const built = Object.fromEntries(
    ['editor', 'diff', 'terminal', 'browser', 'studio', 'session-goal'].map((name) => [name, [`assets/${name}.js`]])
  );
  _setChunkFilesForTest(built);
  const idle = [];
  const enqueue = (callback) => idle.push(callback);
  _resetBootWarmupForTest({ requestIdleCallback: enqueue, setTimeout: enqueue, clearTimeout: () => {} });
  t.after(() => {
    _setChunkFilesForTest({});
    _resetBootWarmupForTest();
  });

  function Boot() {
    useAppModuleWarmup(true);
    useAppWorkspaceWarmup({ ready: true, workspace, sessions: [] });
    return null;
  }
  await act(async () => root.render(React.createElement(Boot)));
  await act(async () => {
    for (let round = 0; round < 500 && !window.__mixdogBootWarmupDrained; round += 1) {
      for (const link of document.querySelectorAll('link[rel="modulepreload"]:not([data-landed])')) {
        link.dataset.landed = '';
        link.dispatchEvent(new window.Event('load'));
      }
      if (idle.length) idle.shift()();
      else await new Promise((resolve) => setTimeout(resolve, 1));
    }
  });
  assert.equal(window.__mixdogBootWarmupDrained, true);
  const preloaded = [...document.querySelectorAll('link[rel="modulepreload"]')].map((link) => link.getAttribute('href'));
  assert.deepEqual(
    preloaded.sort(),
    Object.values(built)
      .flat()
      .map((file) => `./${file}`)
      .sort()
  );
  assert.equal(editorPaneModule.peek(), null, 'a file tab behind the shown one is not evaluated');
  assert.equal(terminalPaneModule.peek(), null, 'a terminal tab behind the shown one is not evaluated');
  assert.equal(browserPaneModule.peek(), null, 'a browser tab behind the shown one is not evaluated');
  assert.equal(studioViewModule.peek(), null, 'a Studio tab behind the shown one is not evaluated');
  await act(async () => root.unmount());
});

test("a restored project conversation's Source Control state is read at idle without evaluating the dock", async (t) => {
  const { utilityDockModule } = await import('./app-snapshot-views.tsx');
  const { useAppDockWarmup } = await import('./use-app-boot.ts');
  const statusReads = [];
  window.mixdogDesktop = {
    gitStatus: async (cwd) => {
      statusReads.push(cwd);
      return { repository: false, files: [] };
    },
  };
  const idle = [];
  const enqueue = (callback) => idle.push(callback);
  _resetBootWarmupForTest({ requestIdleCallback: enqueue, setTimeout: enqueue, clearTimeout: () => {} });
  armBootWarmup();
  t.after(() => _resetBootWarmupForTest());
  function Boot() {
    useAppDockWarmup(true, 'C:/dock-repo');
    return null;
  }
  const host = document.createElement('div');
  document.body.append(host);
  const { createRoot } = await import('react-dom/client');
  const dockRoot = createRoot(host);
  await act(async () => dockRoot.render(React.createElement(Boot)));
  await act(async () => {
    for (let round = 0; round < 500 && !window.__mixdogBootWarmupDrained; round += 1) {
      if (idle.length) idle.shift()();
      else await new Promise((resolve) => setTimeout(resolve, 1));
    }
  });
  assert.equal(window.__mixdogBootWarmupDrained, true);
  assert.deepEqual(statusReads, ['C:/dock-repo'], 'the git state is read ahead');
  assert.equal(utilityDockModule.peek(), null, 'the utility dock is not evaluated for it');
  await act(async () => dockRoot.unmount());
  host.remove();
});
