// What a phone's idle lane does with the editor, its largest pane: stored for the first open, never compiled ahead of it.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const connection = {};
const fetched = [];
const { window, document, root, restore } = installTestDom(null, {
  globals: {
    navigator: {
      userAgent: 'Mozilla/5.0 (Linux; Android 15; Pixel 8) AppleWebKit/537.36 Chrome/131 Mobile Safari/537.36',
      maxTouchPoints: 5,
      connection,
    },
    fetch: async (url) => {
      fetched.push(url);
      return new Response('');
    },
  },
  expose: ['Node', 'Element', 'HTMLElement', 'Event', 'CustomEvent'],
  rootId: 'root',
});
test.after(() => restore());

const { _bootWarmupPendingForTest, _noteBootWarmupInputForTest, _resetBootWarmupForTest, armBootWarmup } = await import(
  './boot-warmup.ts'
);
const { _setChunkFilesForTest } = await import('./chunk-prefetch.ts');
const { isMobileDeviceSurface } = await import('./mobile-surface.ts');
const { navigationKey } = await import('./text-format.ts');
const { phoneSheetPaneWarmups, useAppModuleWarmup, useAppWorkspaceWarmup } = await import('./use-app-boot.ts');

async function drain(idle) {
  await act(async () => {
    for (let round = 0; round < 500 && !window.__mixdogBootWarmupDrained; round += 1) {
      for (const link of document.querySelectorAll('link[rel="modulepreload"]:not([data-landed])')) {
        link.dataset.landed = '';
        link.dispatchEvent(new window.Event('load'));
      }
      if (idle.length) idle.shift()();
      else await new Promise((resolve) => setImmediate(resolve));
    }
  });
}

/** Runs what `queue` schedules on a phone with the given link to its end: the files it stored and those it had compiled. */
async function warm(link, queue) {
  for (const key of Object.keys(connection)) delete connection[key];
  Object.assign(connection, link);
  fetched.length = 0;
  delete window.__mixdogBootWarmupDrained;
  _setChunkFilesForTest(
    Object.fromEntries(
      ['editor', 'diff', 'terminal', 'browser', 'visualize', 'settings'].map((name) => [name, [`assets/${name}.js`]])
    )
  );
  const idle = [];
  const enqueue = (callback) => idle.push(callback);
  _resetBootWarmupForTest({ requestIdleCallback: enqueue, setTimeout: enqueue, clearTimeout: () => {} });
  const stop = await queue();
  _noteBootWarmupInputForTest(0);
  armBootWarmup();
  await drain(idle);
  const compiled = [...document.head.querySelectorAll('link')].map((preload) => preload.getAttribute('href'));
  for (const preload of document.head.querySelectorAll('link')) preload.remove();
  await stop();
  return { stored: [...fetched], compiled };
}

const COSTLY_LINKS = [
  { type: 'cellular', effectiveType: '4g' },
  { type: 'wifi', saveData: true },
];

const warmIntent = (link, ask) =>
  warm(link, async () => {
    await ask();
    return () => undefined;
  });

const sheetPanes = async () => {
  const cancels = phoneSheetPaneWarmups();
  window.dispatchEvent(new window.Event('pointerdown'));
  return async () => {
    for (const cancel of cancels) cancel();
  };
};

const hiddenFileTab = async () => {
  const shown = { kind: 'new', draftId: 'd1' };
  const tabs = [shown, { kind: 'file', project: 'C:/repo', rel: 'a.ts' }];
  const leaf = { type: 'leaf', id: 'L1', tabs, activeKey: navigationKey(shown) };
  const workspace = { focusedLeafId: 'L1', leaves: [leaf] };
  window.mixdogDesktop = { readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: null })) };
  function Boot() {
    useAppWorkspaceWarmup({ ready: true, workspace });
    return null;
  }
  await act(async () => root.render(React.createElement(Boot)));
  return () => act(async () => root.render(null));
};

for (const [name, queue] of [
  ['the side sheet’s editor', sheetPanes],
  ['a hidden file tab’s editor', hiddenFileTab],
]) {
  test(`${name} is stored on a phone, not compiled`, async () => {
    assert.equal(isMobileDeviceSurface(), true);
    for (const link of [{ type: 'wifi', effectiveType: '4g' }, {}]) {
      const { stored, compiled } = await warm(link, queue);
      assert.deepEqual(stored, ['./assets/editor.js'], 'a browser that names no link type counts as unrestricted');
      assert.equal(compiled.includes('./assets/editor.js'), false);
    }
  });

  test(`${name} is not downloaded over a cellular or metered link`, async () => {
    for (const link of COSTLY_LINKS) {
      const { stored, compiled } = await warm(link, queue);
      assert.deepEqual(stored, []);
      assert.equal(compiled.includes('./assets/editor.js'), false);
    }
  });
}

test('focusing or hovering a file downloads the editor only over a link that costs nothing', async (t) => {
  const widgets = await import('./lazy-widgets.ts');
  let intent;
  t.mock.module('./lazy-widgets.ts', {
    namedExports: { ...widgets, setEditorChunkFetch: (fetchChunks) => (intent = fetchChunks) },
  });
  await import('./use-app-boot.ts?intent');
  // Nothing is awaited: the preload links land only in a browser.
  const asks = async () => void intent();
  for (const link of COSTLY_LINKS) {
    assert.deepEqual(await warmIntent(link, asks), { stored: [], compiled: [] });
  }
  assert.deepEqual((await warmIntent({ type: 'wifi', effectiveType: '4g' }, asks)).compiled, ['./assets/editor.js']);
});

test('the other panes keep their early download', async () => {
  const { compiled } = await warm({ type: 'cellular', effectiveType: '4g' }, sheetPanes);
  assert.ok(compiled.includes('./assets/diff.js'));
  assert.ok(compiled.includes('./assets/terminal.js'));
});

test('a phone’s start queues no panel it does not show; the first touch does', async (t) => {
  _resetBootWarmupForTest({ setTimeout: () => 0, clearTimeout: () => {} });
  const workspace = { focusedLeafId: 'L1', leaves: [{ type: 'leaf', id: 'L1', tabs: [], activeKey: '' }] };
  function Boot() {
    useAppModuleWarmup(true);
    useAppWorkspaceWarmup({ ready: true, workspace });
    return null;
  }
  await act(async () => root.render(React.createElement(Boot)));
  t.after(() => act(async () => root.render(null)));
  const panels = () =>
    _bootWarmupPendingForTest().filter((id) => /^module:(session-goal|utility-dock|usage-flyout|sidebar:.*)$/.test(id));
  assert.deepEqual(panels(), []);
  window.dispatchEvent(new window.Event('pointerdown'));
  for (const id of ['module:session-goal', 'module:utility-dock', 'module:usage-flyout'])
    assert.ok(panels().includes(id));
  assert.ok(panels().some((id) => id.startsWith('module:sidebar:')));
});
