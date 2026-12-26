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

/** A core window's tree with `src`, `src/deep` and `docs` open; `change` delivers one `fs/changed` batch of its watch. */
async function watchedTree(t) {
  let watchId = '';
  let push = () => {};
  const listings = {
    '': [
      { name: 'docs', dir: true },
      { name: 'src', dir: true },
    ],
    src: [
      { name: 'deep', dir: true },
      { name: 'main.ts', dir: false },
    ],
    'src/deep': [{ name: 'low.ts', dir: false }],
    docs: [{ name: 'guide.md', dir: false }],
  };
  const failing = new Set();
  const view = fixture(t, {
    listings,
    failing,
    api: {
      sections: {
        core: async () => true,
        call: async (method, params) => {
          if (method === 'fs/watch') watchId = params.watchId;
        },
        subscribeFsChanged: (listener) => {
          push = listener;
          return () => {};
        },
      },
    },
  });
  await view.render();
  for (const name of ['src', 'deep', 'docs']) await click(rowFor(name));
  view.calls.length = 0;
  const change = (kind, ...rels) =>
    act(async () => push({ watchId, kind, changedPaths: rels.map((rel) => `C:\\demo\\${rel.replaceAll('/', '\\')}`) }));
  const listed = () => view.calls.splice(0).sort();
  return { ...view, listings, failing, change, listed };
}

test('a watched change re-lists only the open folders it touches', async (t) => {
  const { listings, failing, change, listed } = await watchedTree(t);
  listings.src.push({ name: 'new.ts', dir: false });
  await change('modified', 'src/new.ts', 'src/closed/x.ts');
  assert.deepEqual(listed(), ['src']);
  assert.ok(rowFor('new.ts'));
  await change('git', '.git/index');
  await change('modified', 'other/closed.ts');
  assert.deepEqual(listed(), [], 'nothing open holds them');

  // A renamed folder: its parent, and the open levels its name takes along.
  listings[''] = [
    { name: 'docs', dir: true },
    { name: 'lib', dir: true },
  ];
  failing.add('src').add('src/deep');
  await change('renamed', 'src', 'lib');
  assert.deepEqual(listed(), ['', 'src', 'src/deep']);
  assert.deepEqual(rowNames(), ['docs', 'guide.md', 'lib']);

  // A deleted open folder leaves its parent's rows.
  listings[''] = [{ name: 'lib', dir: true }];
  failing.add('docs');
  await change('removed', 'docs');
  assert.deepEqual(listed(), ['', 'docs']);
  assert.deepEqual(rowNames(), ['lib']);

  await change('overflow');
  assert.deepEqual(listed(), ['', 'docs', 'src', 'src/deep'], 'an overflow names no path: every open folder');
});

test('changes arriving while the tree lists lead to one more run, not one each', async (t) => {
  const { listings, change, listed } = await watchedTree(t);
  const list = window.mixdogDesktop.listProjectDir;
  const held = Promise.withResolvers();
  let running = 0;
  let most = 0;
  window.mixdogDesktop.listProjectDir = async (project, rel) => {
    running += 1;
    most = Math.max(most, running);
    const entries = list(project, rel);
    await held.promise;
    running -= 1;
    return entries;
  };
  await change('modified', 'src/a.ts');
  for (let index = 0; index < 5; index += 1) await change('modified', 'src/a.ts');
  assert.deepEqual(listed(), ['src'], 'one run at a time');
  listings.src.push({ name: 'late.ts', dir: false });
  await act(async () => held.resolve());
  assert.deepEqual(listed(), ['src'], 'the five batches are one more run');
  assert.equal(most, 1);
  assert.ok(rowFor('late.ts'), 'what changed meanwhile is shown');
});

/** Leaves every listing of `rels` unanswered; `answer(rel)` answers its newest one with what the folder holds then. */
function unanswered(listings, ...rels) {
  const list = window.mixdogDesktop.listProjectDir;
  const asked = new Map();
  window.mixdogDesktop.listProjectDir = async (project, rel) => {
    const entries = list(project, rel);
    if (!rels.includes(rel)) return entries;
    const reply = Promise.withResolvers();
    asked.set(rel, reply);
    return reply.promise;
  };
  return (rel) => act(async () => asked.get(rel).resolve(listings[rel].map((entry) => ({ ...entry }))));
}

test('a folder whose listing is never answered holds back no other folder', async (t) => {
  const { listings, change, listed } = await watchedTree(t);
  const answer = unanswered(listings, '', 'src');
  await change('modified', 'src/a.ts', 'top.ts');
  assert.deepEqual(listed(), ['', 'src']);

  listings.docs.push({ name: 'added.md', dir: false });
  await change('modified', 'docs/added.md');
  assert.deepEqual(listed(), ['docs']);
  assert.ok(rowFor('added.md'));
  listings['src/deep'].push({ name: 'deeper.ts', dir: false });
  await change('overflow');
  assert.deepEqual(listed(), ['docs', 'src/deep'], 'the two still owed an answer are not asked again meanwhile');
  assert.ok(rowFor('deeper.ts'));

  listings.src.push({ name: 'late.ts', dir: false });
  await answer('src');
  assert.ok(rowFor('late.ts'));
  assert.deepEqual(listed(), ['src'], 'what changed meanwhile is its next listing');
});

test('Refresh shows every folder that answers and can be asked for again while one does not', async (t) => {
  const { header, listings, listed } = await watchedTree(t);
  const answer = unanswered(listings, '', 'src');
  const refresh = header.querySelector('[aria-label="Refresh files"]');
  listings.docs.push({ name: 'added.md', dir: false });
  await click(refresh);
  assert.deepEqual(listed(), ['', 'docs', 'src', 'src/deep']);
  assert.ok(rowFor('added.md'));
  assert.ok(refresh.querySelector('.spin'), 'still under way');

  await click(refresh);
  assert.deepEqual(listed(), ['', 'docs', 'src', 'src/deep'], 'the user asks every folder afresh');
  listings[''].push({ name: 'top.ts', dir: false });
  listings.src.push({ name: 'late.ts', dir: false });
  await answer('');
  await answer('src');
  assert.ok(rowFor('top.ts'));
  assert.ok(rowFor('late.ts'));
  assert.equal(refresh.querySelector('.spin'), null);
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

test('of a watched listing and a Refresh of one folder, only the one asked last is shown', async (t) => {
  const { header, change } = await watchedTree(t);
  const refresh = header.querySelector('[aria-label="Refresh files"]');
  const held = heldListings();
  await change('modified', 'src/a.ts', 'top.ts');
  await click(refresh);
  for (const [rel, ...folders] of [
    ['src', 'deep'],
    ['', 'docs', 'src'],
  ]) {
    const [watched, refreshed] = held.of(rel);
    await held.answer(refreshed, ...folders, `new-${rel}.ts`);
    await held.answer(watched, ...folders, `old-${rel}.ts`);
    assert.ok(rowFor(`new-${rel}.ts`), `the Refresh asked last: "${rel}"`);
    assert.equal(rowFor(`old-${rel}.ts`), undefined);
  }

  await change('modified', 'docs/b.md');
  const [refreshed, watched] = held.of('docs');
  await held.answer(watched, 'new-docs.md');
  await held.answer(refreshed, 'old-docs.md');
  assert.ok(rowFor('new-docs.md'), 'the watched listing asked last');
  assert.equal(rowFor('old-docs.md'), undefined);
});

test('an expanded folder’s late first listing does not replace a newer Refresh, whose failure shows when there are no rows', async (t) => {
  const view = fixture(t, {
    listings: {
      '': [
        { name: 'docs', dir: true },
        { name: 'src', dir: true },
      ],
    },
  });
  await view.render();
  const held = heldListings();
  await click(rowFor('src'));
  await click(rowFor('docs'));
  await click(view.header.querySelector('[aria-label="Refresh files"]'));
  const [srcOpened, srcRefreshed] = held.of('src');
  await held.answer(srcRefreshed, 'new.ts');
  await held.answer(srcOpened, 'old.ts');
  assert.deepEqual(
    rowNames().filter((name) => name.endsWith('.ts')),
    ['new.ts']
  );

  const [docsOpened, docsRefreshed] = held.of('docs');
  await held.refuse(docsRefreshed);
  await held.answer(docsOpened, 'old.md');
  assert.equal(rowFor('old.md'), undefined);
  const tree = document.querySelector('.dock-files-tree');
  assert.match(tree.textContent, /Couldn't list this folder\./, 'the folder does not stay blank');
});

test('a folder that failed to list loses its error with the next listing that answers', async (t) => {
  const { header, listings, failing, change } = await watchedTree(t);
  const refresh = header.querySelector('[aria-label="Refresh files"]');
  const text = () => document.querySelector('.dock-files-tree').textContent;
  for (const [name, listAgain] of [
    ['one', () => click(refresh)],
    ['two', () => change('modified', 'two/x.ts')],
  ]) {
    listings[''].push({ name, dir: true });
    failing.add(name);
    await click(refresh);
    await click(rowFor(name));
    assert.match(text(), /Couldn't list this folder\./);
    failing.delete(name);
    await listAgain();
    assert.doesNotMatch(text(), /Couldn't list this folder\./, 'an empty folder, not a failed one');
    listings[name] = [{ name: `${name}.ts`, dir: false }];
    await click(refresh);
    assert.ok(rowFor(`${name}.ts`));
  }
});

test('Refresh asks for the root when its first listing was never answered', async (t) => {
  const view = fixture(t, { listings: {} });
  const held = heldListings();
  await view.render({ projectPath: 'C:/hung' });
  await click(view.header.querySelector('[aria-label="Refresh files"]'));
  const [first, asked] = held.of('', 'C:/hung');
  assert.ok(asked, 'asked again');
  await held.answer(asked, 'src', 'readme.md');
  assert.deepEqual(rowNames(), ['src', 'readme.md']);
  await held.answer(first, 'old.md');
  assert.deepEqual(rowNames(), ['src', 'readme.md']);
});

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

test('a tree opened again asks for the root its last tree never got', async (t) => {
  const { resetExplorerRootCache, setCurrentExplorerProject } = await import('./explorer-root-cache.ts');
  setCurrentExplorerProject('C:/demo');
  t.after(resetExplorerRootCache);
  const listings = { '': [{ name: 'readme.md', dir: false }] };
  const view = fixture(t, { listings });
  const list = window.mixdogDesktop.listProjectDir;
  unanswered(listings, '');
  await view.render();
  assert.deepEqual(view.calls, ['']);
  await view.close();

  window.mixdogDesktop.listProjectDir = list;
  await view.render();
  assert.deepEqual(view.calls, ['', '']);
  assert.deepEqual(rowNames(), ['readme.md']);
});

test('a tree shown again re-lists every open folder with the first change: it watched nothing while hidden', async (t) => {
  const { render, listings, change, listed } = await watchedTree(t);
  await render({ active: false });
  listings.docs.push({ name: 'missed.md', dir: false });
  await render({ active: true });
  await change('modified', 'src/main.ts');
  assert.deepEqual(listed(), ['', 'docs', 'src', 'src/deep']);
  assert.ok(rowFor('missed.md'));
  await change('modified', 'src/main.ts');
  assert.deepEqual(listed(), ['src']);
});

test('a folder changed while folded is re-listed once it is open again', async (t) => {
  const { listings, change, listed } = await watchedTree(t);
  await click(rowFor('docs'));
  listings.docs.push({ name: 'added.md', dir: false });
  await change('modified', 'docs/added.md');
  assert.deepEqual(listed(), [], 'a folded folder is not listed');
  await click(rowFor('docs'));
  await change('modified', 'src/main.ts');
  assert.deepEqual(listed(), ['docs', 'src']);
  assert.ok(rowFor('added.md'));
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

test('a file’s menu names its openings and marks the one a press uses; what only another program opens has that one alone', async (t) => {
  const listings = { '': ['a.txt', 'b.zip'].map((name) => ({ name, dir: false })) };
  const view = fixture(t, { listings });
  await view.render();
  for (const [name, openings] of [
    ['a.txt', ['Open in Mixdog', 'Open in default app']],
    ['b.zip', ['Open in default app']],
  ]) {
    await act(async () =>
      rowFor(name).dispatchEvent(new window.MouseEvent('contextmenu', { bubbles: true, cancelable: true }))
    );
    const labels = [...document.querySelectorAll('.dock-file-menu button')].map((node) => node.textContent);
    assert.deepEqual(labels.slice(0, labels.indexOf('CutCtrl+X')), openings, name);
    const marks = [...document.querySelectorAll('.dock-file-menu [role="menuitemradio"]')];
    assert.deepEqual(
      marks.map((node) => [node.textContent, node.getAttribute('aria-checked'), Boolean(node.querySelector('svg'))]),
      openings.map((label, at) => [label, String(at === 0), at === 0]),
      name
    );
    assert.equal(document.activeElement, marks[0], 'the keyboard starts on the first entry');
    await act(async () =>
      marks[0].dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
    );
    assert.notEqual(document.activeElement, marks[0]);
    if (marks[1]) assert.equal(document.activeElement, marks[1]);
    await act(async () =>
      document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    );
  }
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
    'every row is a drag handle'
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

test('a folder frame goes when the drag leaves the tree from a row, and several files travel as their count', async (t) => {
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
  const cards = () => [...document.querySelectorAll('.drag-lift-card')].map((card) => card.textContent);
  const gaps = () => [...document.querySelectorAll('[data-lifted]')].map(labelOf);
  const framed = () => [...document.querySelectorAll('.mx-drop-zone')].length;

  await drag(rowFor('src'), 'dragstart');
  assert.deepEqual([cards(), gaps()], [['src'], ['src']], 'one row is lifted itself');
  await drag(rowFor('docs'), 'dragover');
  await drag(rowFor('docs'), 'dragleave', { relatedTarget: rowFor('notes.md') });
  assert.equal(framed(), 1, 'on its way to another row');
  await drag(rowFor('docs'), 'dragleave', { relatedTarget: document.body });
  assert.equal(framed(), 0, 'gone beside the tree');
  await drag(rowFor('src'), 'dragend');

  const { default: i18next } = await import('./i18n.ts');
  t.mock.method(i18next, 't', (key, options) => (key === '{{count}} items' ? `${options.count}개 항목` : key));
  await act(async () =>
    rowFor('notes.md').dispatchEvent(new window.MouseEvent('click', { bubbles: true, ctrlKey: true }))
  );
  await drag(rowFor('notes.md'), 'dragstart');
  assert.deepEqual([cards(), gaps()], [['2개 항목'], []], 'several have no one picture');
  await drag(rowFor('notes.md'), 'dragend');
  assert.deepEqual(cards(), []);
});
