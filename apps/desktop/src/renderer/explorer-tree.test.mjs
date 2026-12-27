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
  let root = createRoot(host);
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
    close: async () => {
      await act(async () => root.unmount());
      root = createRoot(host);
    },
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

/** Leaves every listing unanswered from now on; `answer(read, ...names)` answers one (a name without a dot is a folder). */
function heldListings() {
  const asked = [];
  window.mixdogDesktop.listProjectDir = (project, rel) =>
    new Promise((resolve, reject) => asked.push({ project, rel, resolve, reject }));
  return {
    asked,
    of: (rel, project = 'C:/demo') => asked.filter((read) => read.rel === rel && read.project === project),
    answer: (read, ...names) =>
      act(async () => read.resolve(names.map((name) => ({ name, dir: !name.includes('.') })))),
    refuse: (read) => act(async () => read.reject(new Error('EACCES: not readable'))),
  };
}

test('late listings and changes of the project left behind never reach the tree of the next one', async (t) => {
  const created = Promise.withResolvers();
  const view = fixture(t, {
    listings: {
      '': [
        { name: 'docs', dir: true },
        { name: 'src', dir: true },
      ],
    },
    api: { createProjectEntry: () => created.promise },
  });
  await view.render();
  const held = heldListings();
  await click(rowFor('src'));
  await click(rowFor('docs'));
  await click(view.header.querySelector('[aria-label="New file"]'));
  const input = document.querySelector('.explorer-edit-row input');
  await type(input, 'src/made.ts');
  await press(input, 'Enter');

  await view.render({ projectPath: 'C:/other', readinessKey: 'other' });
  await held.answer(held.of('', 'C:/other')[0], 'docs', 'src', 'b.ts');
  await click(rowFor('src'));
  await held.answer(held.of('src', 'C:/other')[0], 'b-src.ts');
  await click(rowFor('docs'));
  const shown = ['docs', 'src', 'b-src.ts', 'b.ts'];
  assert.deepEqual(rowNames(), shown);

  await held.answer(held.of('src')[0], 'a-src.ts');
  await held.refuse(held.of('docs')[0]);
  assert.deepEqual(rowNames(), shown);
  assert.doesNotMatch(document.querySelector('.dock-files-tree').textContent, /Couldn't list this folder\./);

  const before = held.asked.length;
  await act(async () => created.resolve());
  assert.equal(held.asked.length, before, 'the former project is not listed any more');
  assert.deepEqual(rowNames(), shown);
  await held.answer(held.of('docs', 'C:/other')[0], 'b-docs.md');
  assert.ok(rowFor('b-docs.md'), 'its own listing still arrives');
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
