import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
const { overrideConfirmAction } = await import('./app-confirm.tsx');

// React DOM decides ONCE, at module evaluation, whether the host supports
// native input events; evaluated without a document it falls back to the IE
// `onpropertychange` polyfill, which calls attachEvent on focus and never
// delivers onChange. So the DOM globals land first and react-dom/client plus
// the pane are imported afterwards (same order as goal-entry.test.mjs).
const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
    pretendToBeVisual: true,
  },
  expose: ['Node', 'HTMLElement', 'HTMLInputElement', 'Event', 'KeyboardEvent'],
});
after(restore);

const { createRoot } = await import('react-dom/client');
const { FilesRootPane } = await import('./ExplorerTree.tsx');

const treeRows = () => [...document.querySelectorAll('[role="treeitem"]')];
// The label span is the only unclassed span in a row (twistie, Seti glyph and
// Git badge all carry classes).
const labelOf = (element) => element.querySelector('span:not([class])')?.textContent ?? '';
const rowNames = () => treeRows().map(labelOf);
const rowFor = (name) => treeRows().find((candidate) => labelOf(candidate) === name);
const click = (element) => act(async () => element.click());
const press = (element, key) =>
  act(async () => element.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })));
// The native setter keeps React's value tracker honest, so the dispatched
// input/change pair reaches the pane's onChange instead of being deduped.
const type = (input, value) =>
  act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input, value);
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
    input.dispatchEvent(new window.Event('change', { bubbles: true }));
  });

function fixture(t, { listings, failing = new Set(), api = {}, strict = false }) {
  const calls = [];
  const opened = [];
  const readiness = [];
  window.mixdogDesktop = {
    listProjectDir: async (_project, rel) => {
      calls.push(rel);
      if (failing.has(rel)) throw new Error(`EACCES: ${rel} is not readable`);
      return (listings[rel] ?? []).map((entry) => ({ ...entry }));
    },
    ...api,
  };
  const host = document.createElement('main');
  const header = document.createElement('div');
  document.body.append(host, header);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    header.remove();
  });
  return {
    calls,
    opened,
    readiness,
    header,
    render: (props = {}) => {
      const pane = React.createElement(FilesRootPane, {
        projectPath: 'C:/demo',
        gitStatus: null,
        changed: new Set(),
        activeFileKey: '',
        active: true,
        readinessKey: 'files',
        onReadyChange: (key, ready) => readiness.push([key, ready]),
        onOpenFile: (_project, rel, mode) => opened.push([rel, mode]),
        headerSlot: header,
        ...props,
      });
      return act(async () => root.render(strict ? React.createElement(React.StrictMode, null, pane) : pane));
    },
  };
}

test('the first listing renders the sorted root and expanding lists only that folder', async (t) => {
  const view = fixture(t, {
    listings: {
      '': [
        { name: 'readme.md', dir: false },
        { name: 'src', dir: true },
      ],
      src: [{ name: 'main.ts', dir: false }],
    },
  });
  await view.render();
  assert.deepEqual(view.calls, ['']);
  assert.deepEqual(view.readiness, [
    ['files', false],
    ['files', true],
  ]);
  assert.deepEqual(rowNames(), ['src', 'readme.md']);

  await click(rowFor('src'));
  assert.deepEqual(view.calls, ['', 'src']);
  assert.deepEqual(rowNames(), ['src', 'main.ts', 'readme.md']);
  assert.equal(rowFor('src').getAttribute('aria-expanded'), 'true');
  assert.equal(rowFor('src').getAttribute('aria-selected'), 'true');

  // Folding and unfolding again are pure state: no repeated listing.
  await click(rowFor('src'));
  assert.deepEqual(rowNames(), ['src', 'readme.md']);
  await click(rowFor('src'));
  assert.deepEqual(view.calls, ['', 'src']);
  assert.deepEqual(rowNames(), ['src', 'main.ts', 'readme.md']);
});

test('a touch tap opens a file pinned; a mouse click keeps the preview-then-double-click pin', async (t) => {
  const view = fixture(t, { listings: { '': [{ name: 'a.ts', dir: false }] } });
  await view.render();
  const clickAs = (pointerType, type = 'click') =>
    act(async () => {
      const event = new window.MouseEvent(type, { bubbles: true, cancelable: true, detail: 1 });
      Object.defineProperty(event, 'pointerType', { value: pointerType });
      rowFor('a.ts').dispatchEvent(event);
    });
  await clickAs('mouse');
  assert.deepEqual(view.opened, [['a.ts', 'preview']]);
  await clickAs('mouse', 'dblclick');
  assert.deepEqual(view.opened.at(-1), ['a.ts', 'pinned']);
  await clickAs('touch');
  assert.deepEqual(view.opened.at(-1), ['a.ts', 'pinned']);
  // A click with no pointer type (keyboard activation, older engines) previews.
  await clickAs(undefined);
  assert.deepEqual(view.opened.at(-1), ['a.ts', 'preview']);
});

test('a double-click on an empty folder line creates a file, as on the blank tree', async (t) => {
  const view = fixture(t, { listings: { '': [] } });
  await view.render();
  const empty = document.querySelector('.dock-files-tree > .mx-empty-state');
  assert.equal(empty?.textContent, 'Empty folder.');
  await act(async () => empty.dispatchEvent(new window.MouseEvent('dblclick', { bubbles: true })));
  assert.ok(document.querySelector('.dock-files-tree .explorer-edit-box input'), 'the new-file row opens');
});

test('a refresh re-lists the root and every expanded folder once and keeps rows a failed listing could not replace', async (t) => {
  const listings = {
    '': [
      { name: 'src', dir: true },
      { name: 'readme.md', dir: false },
    ],
    src: [{ name: 'main.ts', dir: false }],
  };
  const failing = new Set();
  const view = fixture(t, { listings, failing });
  await view.render();
  await click(rowFor('src'));
  view.calls.length = 0;

  listings[''] = [...listings[''], { name: 'added.txt', dir: false }];
  listings.src = [
    { name: 'main.ts', dir: false },
    { name: 'never-shown.ts', dir: false },
  ];
  failing.add('src');
  await click(view.header.querySelector('[aria-label="Refresh files"]'));

  assert.deepEqual([...view.calls].sort(), ['', 'src']);
  assert.deepEqual(rowNames(), ['src', 'main.ts', 'added.txt', 'readme.md']);
  // A refresh that could not read a folder stays silent; the rows it already
  // had remain, and nothing is reported as a tree error.
  assert.equal(document.querySelector('.error-notice'), null);
  assert.equal(view.header.querySelector('[aria-label="Refresh files"]').disabled, false);
});

// React may run a state updater more than once (StrictMode does so on every
// update), so the watcher refresh must not issue its listings from inside one.
test('a watched project change re-lists each expanded folder once, even when React replays the update', async (t) => {
  let notify = () => {};
  const view = fixture(t, {
    strict: true,
    listings: {
      '': [{ name: 'src', dir: true }],
      src: [{ name: 'main.ts', dir: false }],
    },
    api: {
      folderWatch: async () => undefined,
      folderUnwatch: async () => undefined,
      subscribeFolderChanges: (listener) => {
        notify = listener;
        return () => {
          notify = () => {};
        };
      },
    },
  });
  await view.render();
  // StrictMode's mount replay drops the first root listing; a readiness change
  // lists the root again outside that replay.
  await view.render({ readinessKey: 'files-watch' });
  await click(rowFor('src'));
  assert.deepEqual(rowNames(), ['src', 'main.ts']);
  view.calls.length = 0;

  await act(async () => notify('C:/demo'));
  assert.deepEqual(view.calls, ['', 'src']);
});

test('a failed delete keeps exactly the failed entry selected and surfaces the message', async (t) => {
  const trashed = [];
  const view = fixture(t, {
    listings: {
      '': [
        { name: 'keep.txt', dir: false },
        { name: 'locked.txt', dir: false },
      ],
    },
    api: {
      trashProjectEntry: async (_project, rel) => {
        trashed.push(rel);
        throw Object.assign(new Error('EBUSY: resource busy or locked, rename locked.txt'), { code: 'EBUSY' });
      },
    },
  });
  overrideConfirmAction(() => true);
  t.after(() => {
    overrideConfirmAction(null);
  });
  await view.render();
  await click(rowFor('locked.txt'));
  view.calls.length = 0;

  await press(rowFor('locked.txt'), 'Delete');
  assert.deepEqual(trashed, ['locked.txt']);
  assert.equal(rowFor('locked.txt').getAttribute('aria-selected'), 'true');
  assert.equal(rowFor('keep.txt').getAttribute('aria-selected'), 'false');
  // A held file is a known condition: the headline says so, the OS text is behind Show details.
  const notice = document.querySelector('.error-notice');
  assert.match(notice.textContent, /locked\.txt is in use by another program\. Close it, then try again\./);
  await act(async () => notice.querySelector('[aria-expanded]').click());
  assert.match(notice.querySelector('.error-notice-details').textContent, /locked\.txt/);
  // The parent folder is re-listed even though the entry survived.
  assert.deepEqual(view.calls, ['']);
});

test('F2 opens the inline rename with the basename pre-selected and Escape restores the row', async (t) => {
  const view = fixture(t, { listings: { '': [{ name: 'report.txt', dir: false }] } });
  await view.render();
  await click(rowFor('report.txt'));

  await press(rowFor('report.txt'), 'F2');
  const input = document.querySelector('.explorer-edit-row input');
  assert.ok(input);
  assert.equal(input.value, 'report.txt');
  assert.equal(document.activeElement, input);
  assert.deepEqual([input.selectionStart, input.selectionEnd], [0, 'report'.length]);
  assert.equal(rowFor('report.txt'), undefined);

  await press(input, 'Escape');
  assert.equal(document.querySelector('.explorer-edit-row'), null);
  assert.ok(rowFor('report.txt'));
});

// The multi-select delete label must stay a catalog key: an interpolated
// literal ("Delete 2 items") matches no key and renders untranslated.
test('the multi-select delete menu item resolves through the translation catalog', async (t) => {
  const i18n = (await import('./i18n')).default;
  i18n.addResourceBundle('en', 'translation', { 'Delete {{name}}': 'Discard {{name}}' }, true, true);
  t.after(() => i18n.addResourceBundle('en', 'translation', { 'Delete {{name}}': 'Delete {{name}}' }, true, true));
  const view = fixture(t, {
    listings: {
      '': [
        { name: 'a.txt', dir: false },
        { name: 'b.txt', dir: false },
      ],
    },
  });
  await view.render();
  await click(rowFor('a.txt'));
  const mouse = (element, type, init) =>
    act(async () => element.dispatchEvent(new window.MouseEvent(type, { bubbles: true, cancelable: true, ...init })));
  await mouse(rowFor('b.txt'), 'click', { ctrlKey: true });
  await mouse(rowFor('b.txt'), 'contextmenu');

  const remove = document.querySelector('.dock-file-menu button.danger span');
  assert.equal(remove.textContent, 'Discard 2 items');
});

test('menu shortcut hints show on desktop and are hidden on the phone surface', async (t) => {
  const view = fixture(t, { listings: { '': [{ name: 'a.txt', dir: false }] } });
  await view.render();
  const contextMenu = (element) =>
    act(async () => element.dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true })));
  const hints = () => [...document.querySelectorAll('.dock-file-menu-key')].map((node) => node.textContent);
  const root = document.documentElement;
  t.after(() => root.removeAttribute('data-mixdog-mobile-tabs'));

  await contextMenu(rowFor('a.txt'));
  assert.ok(hints().includes('F2'), 'desktop keeps the F2 hint');
  const itemCount = document.querySelectorAll('.dock-file-menu button').length;
  await act(async () => document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));

  root.setAttribute('data-mixdog-mobile-tabs', '');
  await contextMenu(rowFor('a.txt'));
  assert.deepEqual(hints(), [], 'phone surface shows no shortcut hints');
  assert.equal(document.querySelectorAll('.dock-file-menu button').length, itemCount, 'no menu item is removed');
});

test('a right-click on empty tree space or on the root header opens the project-root menu', async (t) => {
  const revealed = [];
  const view = fixture(t, {
    listings: { '': [{ name: 'a.txt', dir: false }] },
    api: { openProjectInExplorer: async (project) => revealed.push(project) },
  });
  await view.render({ showRootHeader: true });
  const contextMenu = (element) =>
    act(async () => element.dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true })));
  const menuLabels = () =>
    [...document.querySelectorAll('.dock-file-menu [role="menuitem"] span:not([class])')].map(
      (label) => label.textContent
    );
  const rootMenu = ['New file…', 'New folder…', 'Paste', 'Reveal in Explorer', 'Copy path'];

  await contextMenu(document.querySelector('.dock-files-tree'));
  assert.deepEqual(menuLabels(), rootMenu);
  await act(async () => window.dispatchEvent(new window.Event('pointerdown')));
  assert.deepEqual(menuLabels(), []);

  await contextMenu(document.querySelector('.workbench-explorer-root'));
  assert.deepEqual(menuLabels(), rootMenu);

  // The root has no project-relative path: revealing it opens the project
  // folder instead of sending an empty path the main process rejects.
  const reveal = [...document.querySelectorAll('.dock-file-menu [role="menuitem"]')].find(
    (item) => item.textContent === 'Reveal in Explorer'
  );
  await click(reveal);
  assert.deepEqual(revealed, ['C:/demo']);
});

test('a nested new name creates the entry, expands each folder it introduced and opens the file', async (t) => {
  const listings = { '': [] };
  const created = [];
  const view = fixture(t, {
    listings,
    api: {
      createProjectEntry: async (_project, relDir, name, dir) => {
        created.push([relDir, name, dir]);
        listings[''] = [{ name: 'app', dir: true }];
        listings.app = [{ name: 'main.ts', dir: false }];
      },
    },
  });
  await view.render();
  await click(view.header.querySelector('[aria-label="New file"]'));
  const input = document.querySelector('.explorer-edit-row input');
  const editBox = () => document.querySelector('.explorer-edit-box');
  assert.ok(input);
  // An empty name blocks, so the bubble clearing after the keystrokes proves
  // the typed value really travelled through onChange into pane state.
  assert.equal(editBox().getAttribute('data-problem'), 'error');

  await type(input, 'app/main.ts');
  assert.equal(editBox().getAttribute('data-problem'), null);
  assert.equal(document.querySelector('.explorer-edit-row input').value, 'app/main.ts');

  await press(input, 'Enter');

  assert.deepEqual(created, [['', 'app/main.ts', false]]);
  assert.deepEqual(view.opened, [['app/main.ts', 'preview']]);
  assert.deepEqual(rowNames(), ['app', 'main.ts']);
  assert.equal(rowFor('main.ts').getAttribute('aria-selected'), 'true');
  assert.equal(document.querySelector('.explorer-edit-row'), null);
});

// The context-menu "Open in default app" goes through the same helper as the
// editor: the host may answer with a confirmation request instead of launching,
// and a rejection is shown rather than swallowed.
async function openDefaultFromMenu(view) {
  await view.render();
  await act(async () =>
    rowFor('run.sh').dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true }))
  );
  const item = [...document.querySelectorAll('.dock-file-menu button')].find(
    (node) => node.textContent === 'Open in default app'
  );
  assert.ok(item);
  await act(async () => item.click());
}
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

test('the tree shows an error when the host refuses to open the file', async (t) => {
  const toasts = [];
  const listener = (event) => toasts.push(event.detail);
  window.addEventListener('mixdog:desktop-toast', listener);
  t.after(() => window.removeEventListener('mixdog:desktop-toast', listener));
  const view = fixture(t, {
    listings: { '': [{ name: 'run.sh', dir: false }] },
    api: {
      openFilePath: async () => {
        throw new Error('No application is associated');
      },
    },
  });
  await openDefaultFromMenu(view);
  await settle();
  assert.equal(toasts.length, 1);
  assert.equal(toasts[0].tone, 'error');
  assert.equal(toasts[0].text, 'Unable to open file');
  assert.match(toasts[0].details, /No application is associated/);
});

test('the tree answers a launch confirmation before the file is opened', async (t) => {
  const calls = [];
  const proto = window.HTMLDialogElement.prototype;
  const hadShowModal = Object.getOwnPropertyDescriptor(proto, 'showModal');
  proto.showModal = function showModal() {
    this.setAttribute('open', '');
  };
  t.after(() => {
    if (hadShowModal) Object.defineProperty(proto, 'showModal', hadShowModal);
    else delete proto.showModal;
  });
  const view = fixture(t, {
    listings: { '': [{ name: 'run.sh', dir: false }] },
    api: {
      openFilePath: async (...args) => {
        calls.push(args);
        return args[3] ? undefined : { confirmationPath: 'C:/demo/run.sh' };
      },
    },
  });
  await openDefaultFromMenu(view);
  await settle();
  assert.equal(calls.length, 1, 'nothing launches before the user answers');
  const run = [...document.querySelectorAll('.file-launch-dialog button')].find((node) => node.textContent === 'Run');
  assert.ok(run, 'the confirmation dialog is shown');
  await act(async () => run.click());
  await settle();
  assert.deepEqual(calls.at(-1), ['C:/demo', 'run.sh', undefined, 'C:/demo/run.sh']);
});

const drag = async (target, type, init = {}) => {
  const event = new window.Event(type, { bubbles: true, cancelable: true });
  const dataTransfer = { setData() {}, getData: () => '', setDragImage() {}, effectAllowed: '', dropEffect: '' };
  Object.assign(event, { dataTransfer, relatedTarget: null, ctrlKey: false, altKey: false, ...init });
  await act(async () => target.dispatchEvent(event));
  return event;
};

test('a dragged row dims; a folder it can land in shows the drop zone, one it cannot refuses the drop', async (t) => {
  const view = fixture(t, {
    listings: {
      '': [
        { name: 'docs', dir: true },
        { name: 'src', dir: true },
        { name: 'notes.md', dir: false },
      ],
    },
  });
  await view.render();
  const tree = document.querySelector('.dock-files-tree');
  assert.ok(
    treeRows().every((row) => row.hasAttribute('data-drag-handle')),
    'every row shows the grab cursor'
  );
  await drag(rowFor('src'), 'dragstart');
  await act(async () => new Promise((resolve) => setTimeout(resolve, 40)));
  assert.equal(rowFor('src').dataset.reordering, 'true', 'the dragged row dims');
  assert.equal(rowFor('docs').dataset.reordering, undefined);

  const self = await drag(rowFor('src'), 'dragover');
  assert.equal(self.defaultPrevented, false, 'a folder never takes itself');
  assert.equal(self.dataTransfer.dropEffect, 'none');
  assert.equal(rowFor('src').hasAttribute('data-drag-invalid'), true);
  assert.equal(rowFor('src').classList.contains('mx-drop-zone'), false);

  const docs = await drag(rowFor('docs'), 'dragover');
  assert.equal(docs.defaultPrevented, true);
  assert.equal(docs.dataTransfer.dropEffect, 'move');
  assert.equal(rowFor('docs').classList.contains('mx-drop-zone'), true);
  assert.equal(rowFor('src').hasAttribute('data-drag-invalid'), false);

  // A root file stands for the root, where src already lives: a move there is refused, a copy taken.
  const move = await drag(rowFor('notes.md'), 'dragover');
  assert.equal(move.defaultPrevented, false);
  assert.equal(move.dataTransfer.dropEffect, 'none');
  assert.equal(tree.hasAttribute('data-drag-invalid'), true);
  assert.equal(tree.classList.contains('mx-drop-zone'), false);
  assert.equal(rowFor('docs').classList.contains('mx-drop-zone'), false);
  const copy = await drag(rowFor('notes.md'), 'dragover', { ctrlKey: true });
  assert.equal(copy.defaultPrevented, true);
  assert.equal(copy.dataTransfer.dropEffect, 'copy');
  assert.equal(tree.classList.contains('mx-drop-zone'), true);
  assert.equal(tree.hasAttribute('data-drag-invalid'), false);

  await drag(rowFor('src'), 'dragend');
  assert.equal(rowFor('src').dataset.reordering, undefined);
  assert.equal(document.querySelector('.mx-drop-zone, [data-drag-invalid]'), null);
});

test('a row drag stays with the tree and its marks end with the drag, wherever that ends', async (t) => {
  const view = fixture(t, {
    listings: {
      '': [
        { name: 'docs', dir: true },
        { name: 'src', dir: true },
      ],
    },
  });
  await view.render();
  const bubbled = [];
  const record = (event) => bubbled.push(event.type);
  for (const type of ['dragover', 'drop']) document.body.addEventListener(type, record);
  t.after(() => {
    for (const type of ['dragover', 'drop']) document.body.removeEventListener(type, record);
  });
  const tree = document.querySelector('.dock-files-tree');
  const frame = () => act(async () => new Promise((resolve) => setTimeout(resolve, 40)));

  await drag(rowFor('src'), 'dragstart');
  await frame();
  // Empty tree space stands for the root, where src already lives: refused, and no pane under the tree takes it.
  const background = await drag(tree, 'dragover');
  assert.equal(background.dataTransfer.dropEffect, 'none');
  assert.equal(tree.hasAttribute('data-drag-invalid'), true);
  assert.deepEqual(bubbled, [], 'the tree keeps its row drags from what holds it');

  // The drag leaving the window drops the target mark; the dragged row stays dimmed while it is held.
  await act(async () => window.dispatchEvent(Object.assign(new window.Event('dragleave'), { relatedTarget: null })));
  assert.equal(tree.hasAttribute('data-drag-invalid'), false);
  assert.equal(rowFor('src').dataset.reordering, 'true');

  // A row taken out of the document gets its dragend alone: React never sees it.
  await act(async () => rowFor('src').dispatchEvent(new window.Event('dragend')));
  assert.equal(rowFor('src').dataset.reordering, undefined);

  await drag(rowFor('docs'), 'dragstart');
  await frame();
  const copy = await drag(tree, 'dragover', { ctrlKey: true });
  assert.equal(copy.defaultPrevented, true);
  await drag(tree, 'drop', { ctrlKey: true });
  assert.deepEqual(bubbled, [], 'a drop the tree takes stays its own');

  await drag(rowFor('docs'), 'dragstart');
  await frame();
  await drag(rowFor('src'), 'dragover');
  await act(async () => window.dispatchEvent(new window.Event('dragend')));
  assert.equal(document.querySelector('[data-reordering], .mx-drop-zone, [data-drag-invalid]'), null);
});
