import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

// The DOM globals land before react-dom/client and the pane load (see explorer-tree.test.mjs).
const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['Node', 'HTMLElement', 'HTMLInputElement', 'Event', 'KeyboardEvent'],
});
after(restore);

const { createRoot } = await import('react-dom/client');
const { FilesRootPane } = await import('./ExplorerTree.tsx');

const treeRows = () => [...document.querySelectorAll('[role="treeitem"]')];
const labelOf = (element) => element.querySelector('span:not([class])')?.textContent ?? '';
const rowFor = (name) => treeRows().find((candidate) => labelOf(candidate) === name);
const rowNames = () => treeRows().map(labelOf);
const focused = () => labelOf(document.querySelector('[role="treeitem"].explorer-focused') ?? document.body);
const selected = () =>
  treeRows()
    .filter((row) => row.getAttribute('aria-selected') === 'true')
    .map(labelOf);
const press = (name, key, init = {}) =>
  act(async () =>
    rowFor(name).dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }))
  );

test('the tree keyboard moves focus, extends and clears the selection, folds folders, opens files and pastes', async (t) => {
  const listed = [];
  const opened = [];
  const transfers = [];
  window.mixdogDesktop = {
    listProjectDir: async (_project, rel) => {
      listed.push(rel);
      const listings = {
        '': [
          { name: 'alpha.txt', dir: false },
          { name: 'beta.txt', dir: false },
          { name: 'src', dir: true },
        ],
        src: [{ name: 'main.ts', dir: false }],
      };
      return (listings[rel] ?? []).map((entry) => ({ ...entry }));
    },
    copyProjectEntry: async (_project, rel, target) => transfers.push(['copy', rel, target]),
    moveProjectEntry: async (_project, rel, target) => transfers.push(['move', rel, target]),
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () =>
    root.render(
      React.createElement(FilesRootPane, {
        projectPath: 'C:/demo',
        gitStatus: null,
        changed: new Set(),
        activeFileKey: '',
        active: true,
        readinessKey: 'files',
        onReadyChange: () => {},
        onOpenFile: (_project, rel, mode) => opened.push([rel, mode]),
      })
    )
  );
  assert.deepEqual(rowNames(), ['src', 'alpha.txt', 'beta.txt']);
  await act(async () => rowFor('alpha.txt').click());

  await press('alpha.txt', 'ArrowDown');
  assert.equal(focused(), 'beta.txt');
  assert.deepEqual(selected(), ['beta.txt']);
  await press('beta.txt', 'ArrowUp', { shiftKey: true });
  assert.equal(focused(), 'alpha.txt');
  assert.deepEqual(selected(), ['alpha.txt', 'beta.txt'], 'Shift extends from the anchor');
  await press('alpha.txt', 'Home');
  assert.equal(focused(), 'src');
  assert.deepEqual(selected(), ['src']);

  await press('src', 'ArrowRight');
  assert.deepEqual(rowNames(), ['src', 'main.ts', 'alpha.txt', 'beta.txt'], 'Right opens a folded folder');
  assert.equal(focused(), 'src');
  await press('src', 'ArrowRight');
  assert.equal(focused(), 'main.ts', 'Right on an open folder steps into it');
  await press('main.ts', 'ArrowLeft');
  assert.equal(focused(), 'src', 'Left on a file goes to its folder');
  await press('src', 'ArrowLeft');
  assert.deepEqual(rowNames(), ['src', 'alpha.txt', 'beta.txt'], 'Left folds an open folder');

  await press('src', 'End');
  assert.equal(focused(), 'beta.txt');
  opened.length = 0;
  await press('beta.txt', 'Enter');
  assert.deepEqual(opened, [['beta.txt', 'preview']]);
  await press('beta.txt', 'a', { ctrlKey: true });
  assert.deepEqual(selected(), ['src', 'alpha.txt', 'beta.txt']);
  await press('beta.txt', 'Escape');
  assert.deepEqual(selected(), []);
  assert.equal(focused(), 'beta.txt', 'Escape keeps the focus');

  await press('beta.txt', 'a');
  assert.equal(focused(), 'alpha.txt', 'a typed letter jumps to the next row it starts');
  assert.deepEqual(selected(), ['alpha.txt']);

  await press('alpha.txt', 'c', { ctrlKey: true });
  await press('alpha.txt', 'Home');
  await press('src', 'v', { ctrlKey: true });
  assert.deepEqual(transfers, [['copy', 'alpha.txt', 'src']]);
  await press('src', 'End');
  await press('beta.txt', 'x', { ctrlKey: true });
  await press('beta.txt', 'Home');
  await press('src', 'v', { ctrlKey: true });
  assert.deepEqual(transfers.at(-1), ['move', 'beta.txt', 'src']);
});
