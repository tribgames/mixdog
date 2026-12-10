import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import {
  PaneSideDock,
  normalizePaneSideDocks,
  paneDockActiveRoot,
  paneFilesShowing,
  samePaneSideDocks,
  withPaneDockFileOpened,
  withPaneDockFolderClosed,
  withPaneDockFolderOpened,
} from './pane-side-dock.tsx';
import { usePaneSideDocks } from './pane-side-dock-state.ts';
import { PaneDockFilesSurface } from './pane-dock-files.tsx';
import { sessionSideDockEntryForSession } from './session-side-surface-policy.ts';

const RIGHT = [['source-control'], ['browser'], ['terminal']];
const closed = { open: false, view: 'source-control', surface: '', diff: null };
const folderLink = { project: 'C:/p', rel: 'assets' };

test('a folder link opens the Files surface, replaces in place, persists and closes', () => {
  let entry = withPaneDockFolderOpened(closed, folderLink, 1);
  assert.equal(entry.open, true);
  assert.equal(entry.surface, 'files');
  assert.deepEqual(entry.folder, { ...folderLink, nonce: 1 });
  assert.equal(paneFilesShowing(entry), true);
  assert.equal(paneDockActiveRoot(entry), null);
  entry = withPaneDockFolderOpened(entry, { project: 'C:/p', rel: 'src' }, 2);
  assert.equal(entry.folder.rel, 'src');
  const restored = normalizePaneSideDocks(JSON.parse(JSON.stringify({ a: entry })), ['a'], RIGHT, false);
  assert.deepEqual(restored.a.folder, entry.folder);
  assert.equal(restored.a.surface, 'files');
  assert.ok(!samePaneSideDocks(restored, { a: { ...restored.a, folder: undefined } }));
  // A session's browser surface does not hide the revealed folder.
  assert.equal(sessionSideDockEntryForSession(restored.a, 'sess', 'browser').surface, 'files');
  // Opening a file from the tree follows the side-file rule: the editor takes the body.
  const withFile = withPaneDockFileOpened(entry, { project: 'C:/p', rel: 'src/a.ts' }, 3);
  assert.equal(withFile.surface, 'file');
  assert.equal(withFile.folder.rel, 'src', 'the tree stays mounted behind the editor');
  entry = withPaneDockFolderClosed(entry);
  assert.equal(entry.folder, undefined);
  assert.equal(entry.surface, '');
});

test('opening a folder touches only the pane dock, never the left side panel state', async (t) => {
  const { dom, root } = installTestDom(t, { rootId: 'root' });
  // Left sidebar / side-panel preferences live outside the dock store.
  dom.window.localStorage.setItem('mixdog.desktop.sidebar-view', 'sessions');
  dom.window.localStorage.setItem('mixdog.desktop.sidebar-open', 'true');
  const before = { ...dom.window.localStorage };
  let docks;
  function Harness() {
    docks = usePaneSideDocks({ leafIds: ['p1', 'p2'], groups: RIGHT });
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  const other = docks.docks.p2;
  await act(async () => docks.openFolder('p1', 'C:/p', 'assets/'));
  assert.equal(docks.docks.p1.surface, 'files');
  assert.equal(docks.docks.p1.folder.rel, 'assets');
  assert.equal(docks.docks.p2, other, 'other panes are untouched');
  const after = { ...dom.window.localStorage };
  delete after['mixdog.desktop.pane-side-dock.v1'];
  delete before['mixdog.desktop.pane-side-dock.v1'];
  assert.deepEqual(after, before);
});

test('the dock Files view reveals the folder under the single DockHeaderRow', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
  });
  dom.window.requestAnimationFrame = (callback) => {
    callback(16);
    return 1;
  };
  dom.window.cancelAnimationFrame = () => {};
  const tree = {
    '': [
      { name: 'assets', dir: true },
      { name: 'src', dir: true },
    ],
    assets: [
      { name: 'img', dir: true },
      { name: 'logo.png', dir: false },
    ],
  };
  dom.window.mixdogDesktop = { listProjectDir: async (_project, rel) => tree[rel] ?? [] };
  const opened = [];
  const Icon = () => React.createElement('span');
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () =>
      root.render(
        React.createElement(PaneSideDock, {
          leafId: 'pane-1',
          groups: [['source-control']],
          descriptors: new Map([['source-control', { id: 'source-control', label: 'Source Control', icon: Icon }]]),
          focused: true,
          onSelect() {},
          onClose() {},
          onCloseDiff() {},
          onMoveGroup() {},
          onMoveView() {},
          onFocusPane() {},
          openFileTab() {},
          renderView: () => null,
          renderFilesSurface: (folder, active, side) =>
            React.createElement(PaneDockFilesSurface, {
              folder,
              active,
              onOpenFile: (...args) => opened.push(args),
              onClose: side.onClose,
            }),
          entry: withPaneDockFolderOpened(closed, folderLink, 1),
        })
      )
    );
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.equal(document.querySelectorAll('.dock-header-row').length, 1);
    const header = document.querySelector('.dock-header-row');
    assert.equal(header.querySelector('.dock-header-chip').textContent, 'assets');
    const labels = [...header.querySelectorAll('.dock-header-controls .browser-pane-nav-button')].map((b) =>
      b.getAttribute('aria-label')
    );
    // One row: the folder in Explorer, Expand, ⋯ and Close; Refresh lives in ⋯.
    assert.deepEqual(labels, ['Reveal in Explorer', 'Expand', 'More actions', 'Close panel']);
    await act(async () => header.querySelector('.dock-header-more').click());
    assert.deepEqual(
      [...document.querySelectorAll('.dock-header-menu button')].map((item) => item.textContent),
      ['New File…', 'New Folder…', 'Collapse All', 'Refresh Explorer']
    );
    await act(async () => header.querySelector('.dock-header-more').click());
    const rows = [...document.querySelectorAll('[aria-level]')];
    const assets = rows.find((row) => row.textContent.includes('assets'));
    assert.equal(assets.getAttribute('aria-expanded'), 'true', 'the target folder is expanded');
    assert.equal(assets.getAttribute('aria-selected'), 'true', 'and selected');
    assert.ok(
      rows.some((row) => row.textContent.includes('logo.png')),
      'its children are listed'
    );
    assert.equal(document.querySelector('.side-file-status-row'), null, 'the Files tree draws no editor footer');
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('a server window offers no Reveal in Explorer for its project root, which lives on the server', async (t) => {
  const { dom, root } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
  });
  const revealed = [];
  dom.window.mixdogDesktop = {
    connection: { id: 'h1', kind: 'ssh', name: 'srv' },
    listProjectDir: async () => [],
    openProjectInExplorer: async (project) => void revealed.push(project),
  };
  await act(async () =>
    root.render(
      React.createElement(PaneDockFilesSurface, {
        folder: { project: '/srv/app', rel: '', nonce: 1 },
        active: true,
        onOpenFile() {},
        onClose() {},
      })
    )
  );
  const header = dom.window.document.querySelector('.dock-header-row');
  assert.equal(header.querySelector('.dock-header-external'), null, 'no ↗');
  assert.equal(
    [...header.querySelectorAll('button')].some((button) => button.getAttribute('aria-label') === 'Reveal in Explorer'),
    false
  );
  await act(async () => header.querySelector('.dock-header-more').click());
  assert.equal(
    [...dom.window.document.querySelectorAll('.dock-header-menu button')].some((item) =>
      item.textContent.includes('Reveal in Explorer')
    ),
    false,
    'nor a menu item'
  );
  assert.deepEqual(revealed, []);
  await act(async () => root.unmount());
});
