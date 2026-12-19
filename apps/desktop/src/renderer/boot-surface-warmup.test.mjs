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

const { _bootWarmupPendingForTest, _resetBootWarmupForTest, armBootWarmup } = await import('./boot-warmup.ts');
const { _setChunkFilesForTest } = await import('./chunk-prefetch.ts');
const { browserPaneModule, editorPaneModule, terminalPaneModule } = await import('./lazy-widgets.ts');
const { studioViewModule } = await import('./studio-loader.ts');
const { navigationKey } = await import('./text-format.ts');
const { useAppDockWarmup, useAppModuleWarmup, useAppWorkspaceWarmup } = await import('./use-app-boot.ts');

async function drainWarmup(idle) {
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
}

test('restored tabs behind the shown one, and the goal capsule, are downloaded at boot, never evaluated', async (t) => {
  window.mixdogDesktop = { readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: null })) };
  const shown = { kind: 'new', draftId: 'd1' };
  const behind = [
    { kind: 'session', id: 's1' },
    { kind: 'file', project: 'C:/repo', rel: 'a.ts' },
    { kind: 'file', project: 'C:/repo', rel: 'b.ts' },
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
    for (const link of document.head.querySelectorAll('link')) link.remove();
    _setChunkFilesForTest({});
    _resetBootWarmupForTest();
  });

  function Boot() {
    useAppModuleWarmup(true);
    useAppWorkspaceWarmup({ ready: true, workspace });
    return null;
  }
  await act(async () => root.render(React.createElement(Boot)));
  const surfaceTasks = _bootWarmupPendingForTest().filter((id) => id.startsWith('chunk:'));
  assert.deepEqual(
    surfaceTasks.sort(),
    ['chunk:browser', 'chunk:diff', 'chunk:file', 'chunk:studio', 'chunk:terminal'],
    'non-surface tabs and duplicate hidden tabs collapse to one warmup task per surface kind'
  );
  await drainWarmup(idle);
  assert.equal(window.__mixdogBootWarmupDrained, true);
  const preloaded = [...document.querySelectorAll('link[rel="modulepreload"]')].map((link) =>
    link.getAttribute('href')
  );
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
  const statusReads = [];
  const dirReads = [];
  window.mixdogDesktop = {
    bootContext: { bootId: 'native-boot' },
    gitStatus: async (cwd) => {
      statusReads.push(cwd);
      return { repository: false, files: [] };
    },
    listProjectDir: async (project, rel) => {
      dirReads.push([project, rel]);
      return [];
    },
  };
  window.__mixdogWindowShown = true;
  const shownStudio = { kind: 'studio', id: 'st-shown' };
  const studioLoads = t.mock.method(studioViewModule, 'load', async () => ({}));
  const workspace = {
    focusedLeafId: 'L1',
    leaves: [
      {
        type: 'leaf',
        id: 'L1',
        tabs: [{ kind: 'studio', id: 'st-hidden' }, shownStudio],
        activeKey: navigationKey(shownStudio),
      },
    ],
  };
  const built = Object.fromEntries(
    ['studio', 'utility-dock', 'usage-flyout', 'sidebar:projects', 'sidebar:extensions'].map((name) => [
      name,
      [`assets/${name.replace(':', '-')}.js`],
    ])
  );
  _setChunkFilesForTest(built);
  const idle = [];
  const enqueue = (callback) => idle.push(callback);
  _resetBootWarmupForTest({ requestIdleCallback: enqueue, setTimeout: enqueue, clearTimeout: () => {} });
  armBootWarmup();
  t.after(() => {
    for (const link of document.head.querySelectorAll('link')) link.remove();
    delete window.__mixdogWindowShown;
    _setChunkFilesForTest({});
    _resetBootWarmupForTest();
  });
  let dockWarm = null;
  function Boot() {
    useAppWorkspaceWarmup({ ready: true, workspace });
    dockWarm = useAppDockWarmup(true, 'C:/dock-repo');
    return null;
  }
  const host = document.createElement('div');
  document.body.append(host);
  const { createRoot } = await import('react-dom/client');
  const dockRoot = createRoot(host);
  try {
    await act(async () => dockRoot.render(React.createElement(Boot)));
    assert.deepEqual(
      [..._bootWarmupPendingForTest()].sort(),
      ['chunk:studio', 'dock:git-state'],
      'native Electron skips sidebar chunks, explorer root, and hidden dock body, and collapses shown+hidden studio to one task'
    );
    await drainWarmup(idle);
    assert.equal(window.__mixdogBootWarmupDrained, true);
    assert.deepEqual(statusReads, ['C:/dock-repo'], 'the git state is read ahead');
    assert.deepEqual(dirReads, [], 'native Electron skips eager explorer root reads at boot');
    assert.equal(dockWarm, false, 'native Electron does not hidden-mount the closed pane dock body');
    assert.equal(utilityDockModule.peek(), null, 'the utility dock is not evaluated for it');
    assert.equal(studioLoads.mock.callCount(), 1, 'the shown tab wins over hidden tabs of the same kind');
    assert.deepEqual(
      [...document.querySelectorAll('link[rel="modulepreload"]')].map((link) => link.getAttribute('href')),
      [],
      'native Electron downloads no unseen sidebar chunks and skips hidden preload for a shown surface kind'
    );
  } finally {
    await act(async () => dockRoot.unmount());
    host.remove();
  }
});

test('an SSH server window with a native boot id keeps sidebar chunk, explorer root, and dock body warmup', async (t) => {
  const { resetExplorerRootCache } = await import('./explorer-root-cache.ts');
  const { purgeDockGitState } = await import('./utility-dock-git-state.ts');
  const statusReads = [];
  const dirReads = [];
  window.mixdogDesktop = {
    bootContext: { bootId: 'ssh-boot' },
    connection: { id: 'srv-1', kind: 'ssh', name: 'build-box' },
    gitStatus: async (cwd) => {
      statusReads.push(cwd);
      return { repository: true, files: [] };
    },
    listProjectDir: async (project, rel) => {
      dirReads.push([project, rel]);
      return [];
    },
  };
  window.__mixdogWindowShown = true;
  const workspace = {
    focusedLeafId: 'L1',
    leaves: [{ type: 'leaf', id: 'L1', tabs: [{ kind: 'new', draftId: 'd1' }], activeKey: 'new:d1' }],
  };
  const built = Object.fromEntries(
    ['utility-dock', 'usage-flyout', 'sidebar:extensions'].map((name) => [
      name,
      [`assets/ssh-${name.replace(':', '-')}.js`],
    ])
  );
  _setChunkFilesForTest(built);
  const idle = [];
  const enqueue = (callback) => idle.push(callback);
  _resetBootWarmupForTest({ requestIdleCallback: enqueue, setTimeout: enqueue, clearTimeout: () => {} });
  armBootWarmup();
  t.after(() => {
    for (const link of document.head.querySelectorAll('link')) link.remove();
    delete window.__mixdogWindowShown;
    purgeDockGitState('/srv/repo');
    resetExplorerRootCache();
    _setChunkFilesForTest({});
    _resetBootWarmupForTest();
  });
  let dockWarm = null;
  function Boot() {
    useAppWorkspaceWarmup({ ready: true, workspace });
    dockWarm = useAppDockWarmup(true, '/srv/repo');
    return null;
  }
  const host = document.createElement('div');
  document.body.append(host);
  const { createRoot } = await import('react-dom/client');
  const sshRoot = createRoot(host);
  try {
    await act(async () => sshRoot.render(React.createElement(Boot)));
    await drainWarmup(idle);
    assert.equal(window.__mixdogBootWarmupDrained, true);
    const preloaded = [...document.querySelectorAll('link[rel="modulepreload"]')].map((link) =>
      link.getAttribute('href')
    );
    assert.deepEqual(preloaded.sort(), [
      './assets/ssh-sidebar-extensions.js',
      './assets/ssh-usage-flyout.js',
      './assets/ssh-utility-dock.js',
    ]);
    assert.deepEqual(statusReads, ['/srv/repo']);
    assert.deepEqual(dirReads, [['/srv/repo', '']]);
    assert.equal(dockWarm, true);
  } finally {
    await act(async () => sshRoot.unmount());
    host.remove();
  }
});
