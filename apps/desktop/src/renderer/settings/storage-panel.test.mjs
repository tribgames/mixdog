import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { fakeStorageCore, storageItem } from '../test-support/storage-core.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';

const MB = 1024 ** 2;
const GB = 1024 ** 3;

const disk = () => [
  storageItem('w1', 'worktrees', 3 * GB, { detail: { merged: true } }),
  storageItem('w2', 'worktrees', 5 * GB, { inUse: 'running' }),
  storageItem('w3', 'worktrees', 1 * GB, { safe: false, detail: { uncommitted: 2, merged: false, unmerged: 3 } }),
  storageItem('t1', 'temporary', 512 * MB, { detail: { owner: 'orphan' } }),
  storageItem('c1', 'conversations', 40 * MB),
  storageItem('m1', 'media', 30 * MB, { detail: { conversations: 3 } }),
  storageItem('m2', 'media', 20 * MB, { detail: { conversations: 2 } }),
];

async function open(t, core) {
  const { root, document, window } = installTestDom(t, {
    rootId: 'root',
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['HTMLElement', 'HTMLInputElement', 'Element', 'Node', 'Event', 'CustomEvent', 'KeyboardEvent'],
  });
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };
  globalThis.React = React;
  const { StoragePanel } = await import('./storage-panel.tsx');
  const { installStorageLink } = await import('../storage-link.ts');
  const { overrideConfirmAction } = await import('../app-confirm.tsx');
  installStorageLink(core.link);
  const questions = [];
  let consent = true;
  overrideConfirmAction((message) => {
    questions.push(message);
    return consent;
  });
  t.after(() => overrideConfirmAction(null));
  const mount = () => act(async () => root.render(React.createElement(StoragePanel)));
  await mount();
  const dialog = () => document.querySelector('.mx-dialog-card');
  const row = (name) =>
    [...document.querySelectorAll('.storage-row')].find(
      (element) => element.querySelector('.mixdog-settings__row-title').textContent === name
    );
  const item = (name) =>
    [...dialog().querySelectorAll('.clean-item')].find(
      (element) => element.querySelector('.clean-item-name').textContent === name
    );
  return {
    window,
    questions,
    row,
    item,
    dialog,
    mount,
    leave: () => act(async () => root.render(null)),
    refuse: () => {
      consent = false;
    },
    agree: () => {
      consent = true;
    },
    /** The question stays open until the answer given back is called. */
    think: () => {
      let answer;
      consent = new Promise((resolve) => {
        answer = resolve;
      });
      return answer;
    },
    title: () => [...dialog().querySelectorAll('h2, .mx-chip')].map((part) => part.textContent).join(' '),
    submit: () => dialog().querySelector('footer .is-primary'),
    click: (element, init = {}) =>
      act(async () =>
        element.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, ...init }))
      ),
    press: (key, init = {}) =>
      act(async () =>
        window.document.activeElement.dispatchEvent(
          new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init })
        )
      ),
    tell: (change) => act(async () => change()),
  };
}

const button = (row) => row.querySelector('button.mx-button');
const checked = (item) => item.querySelector('input').checked;
/** A long list mounts the rows in view by their height, which the test's DOM has not. */
const sizeRows = (window) =>
  Object.defineProperty(window.HTMLElement.prototype, 'offsetHeight', {
    get() {
      return this.matches('.clean-item') ? 33 : 0;
    },
  });
const sent = (core, method) => core.calls.filter(([called]) => called === method).map(([, { input }]) => input);
const cleaned = (core) => sent(core, 'storage/cleanStorage').map(({ ids }) => ids);
const previewed = (core) => sent(core, 'storage/previewStorageClean').map(({ ids }) => ids);

test('the page names every kind with its size; a figure still being taken carries the working mark', async (t) => {
  const core = fakeStorageCore(disk());
  const page = await open(t, core);
  const names = ['Total', 'Worktrees', 'Temporary files', 'Conversation history', 'Agent work'];
  names.push('Images and video', 'Attachments', 'Other');
  assert.deepEqual(
    [...document.querySelectorAll('.storage-row .mixdog-settings__row-title')].map((title) => title.textContent),
    names
  );
  assert.equal(page.row('Worktrees').querySelector('.storage-size').textContent, '9 GB');
  assert.equal(button(page.row('Total')).textContent, 'Clean up all');
  assert.equal(button(page.row('Worktrees')).getAttribute('aria-label'), 'Clean up Worktrees');
  assert.deepEqual(
    names.map((name) => button(page.row(name)).disabled),
    [false, false, false, false, true, false, true, true]
  );
  const marks = () => document.querySelectorAll('.storage-working [aria-label="Measuring…"]').length;
  assert.equal(marks(), 0);
  await page.tell(() => core.measure(true));
  assert.equal(marks(), names.length);
  assert.equal(page.row('Worktrees').querySelector('.storage-size').textContent, '9 GB');
  await page.tell(() => core.measure(false));
  assert.equal(marks(), 0);
});

test('cleaning up all offers what is disposable by kind, all checked, and shows its run in place', async (t) => {
  const core = fakeStorageCore(disk());
  const page = await open(t, core);
  await page.click(button(page.row('Total')));
  assert.equal(page.title(), 'Clean up 2 items · 3.5 GB');
  assert.deepEqual(
    [...page.dialog().querySelectorAll('.clean-item-name')].map((name) => name.textContent),
    ['Worktrees', 'w1', 'Temporary files', 't1']
  );
  assert.equal(
    [...page.dialog().querySelectorAll('input')].every((box) => box.checked),
    true
  );

  await page.click(page.submit());
  assert.deepEqual(cleaned(core), [['w1', 't1']]);
  assert.deepEqual(page.questions, [], 'nothing irreplaceable, no second question');
  assert.equal(page.dialog(), null);
  const total = page.row('Total');
  assert.equal(button(total).textContent, 'Cancel');
  assert.equal(button(page.row('Worktrees')).disabled, true, 'one deletion at a time');
  await page.tell(() => core.step({ done: 1, freedBytes: 3 * GB }));
  assert.equal(total.querySelector('[role="progressbar"]').getAttribute('aria-valuenow'), '50');

  await page.click(button(total));
  assert.equal(core.calls.at(-1)[0], 'storage/cancelStorageClean');
  assert.equal(button(total).disabled, true, 'a cancel is asked once');
  const failures = [
    { id: 't1', kind: 'temporary', name: 't1', reason: 'locked' },
    { id: 'w1', kind: 'worktrees', name: 'w1', reason: 'changed' },
  ];
  await page.tell(() => core.step({ state: 'completed', total: 300, done: 300, failures, failed: 205, finishedAt: 1 }));
  assert.equal(total.querySelector('.storage-freed').textContent, '3 GB freed');
  assert.equal(total.querySelector('strong').textContent, '205 items left');
  assert.deepEqual(
    [...total.querySelectorAll('li')].map((left) => left.textContent),
    ['t1Open in another program', 'w1Changed since', '+203']
  );
  await page.click([...total.querySelectorAll('button')].find((each) => each.textContent === 'Retry'));
  assert.deepEqual(cleaned(core).at(-1), ['t1'], 'what changed is chosen anew from the list');
});

test('a kind lists its largest first, disposable ones checked; what is in use says why and stays', async (t) => {
  const core = fakeStorageCore(disk());
  const page = await open(t, core);
  await page.click(button(page.row('Worktrees')));
  assert.deepEqual(
    [...page.dialog().querySelectorAll('.clean-item-name')].map((name) => name.textContent),
    ['Select all', 'w2', 'w1', 'w3']
  );
  assert.equal(page.title(), 'Clean up 1 item · 3 GB');
  const all = page.item('Select all').querySelector('input');
  assert.deepEqual([all.checked, all.indeterminate], [false, true]);
  const locked = page.item('w2');
  assert.equal(locked.querySelector('.clean-item-note').textContent, 'In use');
  assert.equal(locked.querySelector('input').getAttribute('aria-disabled'), 'true');
  await page.click(locked);
  assert.equal(checked(locked), false);

  await page.click(all);
  assert.equal(page.title(), 'Clean up 2 items · 4 GB');
  assert.deepEqual([all.checked, all.indeterminate, checked(page.item('w2'))], [true, false, false]);
  await page.click(all);
  assert.equal(page.submit().disabled, true);
  await page.click(page.item('w1').querySelector('input'));
  await page.click(page.submit());
  assert.deepEqual(core.calls.at(-1)[1], { input: { ids: ['w1'], kind: 'worktrees' } });
  assert.deepEqual(page.questions, []);
  assert.deepEqual(previewed(core), [], 'nothing of it is lost');
  assert.equal(button(page.row('Worktrees')).textContent, 'Cancel', 'the run shows on the row it was started from');
});

test('irreplaceable items are never checked by the app, and a press on them asks once more', async (t) => {
  const core = fakeStorageCore(disk());
  core.shownIn.set('m1', ['a', 'b', 'c']).set('m2', ['c', 'd']);
  const page = await open(t, core);
  await page.click(button(page.row('Images and video')));
  assert.equal(page.submit().disabled, true);
  assert.equal(page.item('m1').querySelector('.clean-item-note').textContent, '3 conversations');
  await page.click(page.item('m1').querySelector('input'));
  page.refuse();
  await page.click(page.submit());
  assert.deepEqual(page.questions[0].split('\n'), [
    'Delete 1 item · 30 MB',
    "Items that can't be restored",
    'Images and video: 1',
    'No longer shown in 3 conversations',
  ]);
  assert.deepEqual(cleaned(core), []);
  assert.notEqual(page.dialog(), null, 'the choice stays after a no');
  await page.click(page.item('Select all').querySelector('input'));
  await page.click(page.submit());
  assert.equal(page.questions[1].split('\n').at(-1), 'No longer shown in 4 conversations', 'each conversation once');
});

test('what a worktree alone holds is looked at as he presses, told, and agreed to for that very work', async (t) => {
  const core = fakeStorageCore(disk());
  const named = { files: ['notes.md'], copies: ['.env', 'api/.env'] };
  const loss = { id: 'w3', uncommitted: 4, unmerged: 3, ...named, stamp: 'as it is now' };
  core.losses.set('w3', loss);
  const page = await open(t, core);
  await page.click(button(page.row('Worktrees')));
  const note = (name) => page.item(name).querySelector('.clean-item-note');
  assert.deepEqual([note('w3').textContent, note('w3').dataset.merged], ['Uncommitted', undefined]);
  assert.deepEqual([note('w1').textContent, note('w1').dataset.merged], ['Merged', '']);
  await page.click(page.item('w3').querySelector('input'));
  assert.deepEqual(previewed(core), []);
  page.refuse();
  await page.click(page.submit());
  assert.deepEqual(previewed(core), [['w1', 'w3']]);
  assert.deepEqual(page.questions[0].split('\n'), [
    'Delete 2 items · 4 GB',
    '3 unmerged commits',
    "Items that can't be restored",
    'w3 · .env, api/.env, notes.md and 1 more',
  ]);
  assert.deepEqual(cleaned(core), [], 'a no deletes nothing');
  page.agree();
  core.losses.set('w3', { ...loss, stamp: 'edited again' });
  await page.click(page.submit());
  assert.deepEqual(sent(core, 'storage/cleanStorage'), [
    { ids: ['w1', 'w3'], kind: 'worktrees', confirmed: [{ ...loss, stamp: 'edited again' }] },
  ]);
});

test('while the core looks the button turns; a look that fails deletes nothing', async (t) => {
  const core = fakeStorageCore(disk());
  const page = await open(t, core);
  await page.click(button(page.row('Worktrees')));
  await page.click(page.item('w3').querySelector('input'));
  const look = core.answers['storage/previewStorageClean'];
  let answer;
  core.answers['storage/previewStorageClean'] = (params) =>
    new Promise((resolve, reject) => {
      answer = { look: () => resolve(look(params)), fail: () => reject(new Error('no answer')) };
    });
  await page.click(page.submit());
  assert.deepEqual([page.submit().getAttribute('aria-busy'), page.submit().textContent], ['true', 'Checking…']);
  await page.click(page.submit());
  await page.press('Escape');
  await page.press('a', { ctrlKey: true });
  assert.equal(previewed(core).length, 1, 'one press, one look');
  assert.equal(page.title(), 'Clean up 2 items · 4 GB', 'the choice he pressed on stands');
  assert.deepEqual([page.questions, cleaned(core)], [[], []]);
  await page.tell(() => answer.fail());
  assert.match(page.dialog().querySelector('.mx-dialog-notes').textContent, /Something went wrong/);
  assert.equal(page.submit().textContent, 'Clean up');
  assert.deepEqual([page.questions, cleaned(core)], [[], []]);
  const decide = page.think();
  await page.click(page.submit());
  await page.tell(() => answer.look());
  assert.equal(page.questions.length, 1);
  const { disabled, textContent } = page.submit();
  assert.deepEqual([disabled, textContent, page.submit().getAttribute('aria-busy')], [true, 'Clean up', null]);
  await page.press('Escape');
  assert.notEqual(page.dialog(), null, 'it waits for the answer');
  await page.tell(() => decide(true));
  assert.equal(cleaned(core).length, 1);
  assert.equal(page.dialog(), null);
});

test('the question names what each worktree loses, or an older core’s numbers, the largest five and how many more', async (t) => {
  const dirty = (at, detail) =>
    storageItem(`w${at}`, 'worktrees', (9 - at) * GB, { safe: false, name: `tree-${at}`, detail });
  const core = fakeStorageCore([
    dirty(0, { uncommitted: 0, unmerged: 2, merged: false }),
    ...[1, 2, 3, 4, 5, 6, 7].map((at) => dirty(at, { uncommitted: at, merged: true })),
  ]);
  core.losses
    .set('w1', { id: 'w1', uncommitted: 1, copies: ['.env'], stamp: 's' })
    .set('w2', { id: 'w2', uncommitted: 2, files: ['a.txt', 'src/b.ts'], stamp: 's' });
  const page = await open(t, core);
  await page.click(button(page.row('Worktrees')));
  await page.click(page.item('Select all').querySelector('input'));
  page.refuse();
  await page.click(page.submit());
  assert.deepEqual(page.questions[0].split('\n').slice(1), [
    '2 unmerged commits',
    "Items that can't be restored",
    'tree-1 · .env',
    'tree-2 · a.txt, src/b.ts',
    ...[3, 4, 5].map((at) => `tree-${at} · Uncommitted files: ${at}`),
    'and 2 more',
  ]);
});

test('a worktree that is not what was listed any more is agreed to by nobody, and stays as changed', async (t) => {
  const core = fakeStorageCore([
    ...disk(),
    storageItem('w4', 'worktrees', 2 * GB, { safe: false, detail: { uncommitted: 1, merged: true } }),
  ]);
  core.losses.set('w3', null);
  const page = await open(t, core);
  await page.click(button(page.row('Worktrees')));
  await page.click(page.item('Select all').querySelector('input'));
  await page.click(page.submit());
  assert.match(page.questions[0], /^Delete 3 items · 6 GB\nItems that can't be restored\nw4 · Uncommitted files: 1$/);
  assert.deepEqual(sent(core, 'storage/cleanStorage')[0].confirmed, [
    { id: 'w4', uncommitted: 1, stamp: 'work in w4' },
  ]);
  const failures = [{ id: 'w3', kind: 'worktrees', name: 'w3', reason: 'changed' }];
  await page.tell(() => core.step({ state: 'completed', done: 3, failures }));
  assert.equal(page.row('Worktrees').querySelector('li').textContent, 'w3Changed since');
});

test('a run that ended on its way says that it stopped, what went and what stayed', async (t) => {
  const core = fakeStorageCore(disk());
  const page = await open(t, core);
  const row = () => page.row('Temporary files');
  const ended = () => row().querySelector('.storage-freed');
  const run = (runId, change) =>
    page.tell(() => core.step({ runId, kind: 'temporary', startedAt: 1_800_000_000_000, ...change }));
  await run('a', { state: 'cancelled', total: 400, done: 51, freedBytes: 4 * MB });
  assert.deepEqual(
    [...ended().children].map((part) => part.textContent),
    ['Cleanup stopped', '51 removed', '4 MB freed']
  );
  assert.equal(ended().querySelector('svg'), null, 'no mark of a whole one');
  assert.match(row().textContent, /349 items left/);

  const failures = [{ id: 't1', kind: 'temporary', name: 't1', reason: 'locked' }];
  await run('b', { state: 'cancelled', total: 3, done: 1, failures });
  assert.equal(ended().textContent, 'Cleanup stopped');
  assert.match(row().textContent, /3 items left/);
  assert.deepEqual(
    [...row().querySelectorAll('li')].map((left) => left.textContent),
    ['t1Open in another program', '+2']
  );
  for (const state of ['interrupted', 'failed']) {
    await run(state, { state, total: 3, done: 2, freedBytes: MB });
    assert.equal(ended().textContent, 'Cleanup stopped2 removed1 MB freed');
    assert.match(row().textContent, /1 item left/);
  }
});

test('Retry asks about, and sends, one list: what stayed and is still there', async (t) => {
  const core = fakeStorageCore(disk());
  const page = await open(t, core);
  const failures = [
    { id: 't1', kind: 'temporary', name: 't1', reason: 'locked' },
    { id: 'w3', kind: 'worktrees', name: 'w3', reason: 'uncommitted' },
    { id: 'w2', kind: 'worktrees', name: 'w2', reason: 'running' },
    { id: 'w9', kind: 'worktrees', name: 'w9', reason: 'unmerged' },
    { id: 'w1', kind: 'worktrees', name: 'w1', reason: 'changed' },
  ];
  const retry = () =>
    page.click([...page.row('Total').querySelectorAll('button')].find((each) => each.textContent === 'Retry'));
  await page.tell(() => core.step({ runId: 'a', startedAt: 1, state: 'completed', total: 5, done: 5, failures }));
  const decide = page.think();
  await retry();
  const again = [...page.row('Total').querySelectorAll('button')].find((each) => each.textContent === 'Retry');
  assert.deepEqual([again.disabled, again.getAttribute('aria-busy')], [true, null], 'locked behind the question');
  await page.tell(() => decide(true));
  assert.deepEqual(page.questions[0].split('\n'), [
    'Delete 3 items · 6.5 GB',
    '3 unmerged commits',
    "Items that can't be restored",
    'w3 · Uncommitted files: 2',
  ]);
  assert.deepEqual(core.calls.at(-1)[1], {
    input: {
      ids: ['t1', 'w3', 'w2'],
      confirmed: [{ id: 'w3', uncommitted: 2, unmerged: 3, stamp: 'work in w3' }],
    },
  });
});

test('Retry of a picture another device chose asks here too, over the ids it sends', async (t) => {
  const core = fakeStorageCore(disk());
  core.shownIn.set('m1', ['a', 'b']);
  const page = await open(t, core);
  const failures = [
    { id: 'm1', kind: 'media', name: 'm1', reason: 'locked' },
    { id: 'm9', kind: 'media', name: 'm9', reason: 'locked' },
  ];
  await page.tell(() =>
    core.step({ runId: 'a', kind: 'media', startedAt: 1, state: 'completed', total: 2, done: 2, failures })
  );
  const pictures = page.row('Images and video');
  await page.click([...pictures.querySelectorAll('button')].find((each) => each.textContent === 'Retry'));
  assert.match(page.questions[0], /^Delete 1 item · 30 MB\n(.*\n)*No longer shown in 2 conversations$/);
  const inputs = ['storage/previewStorageClean', 'storage/cleanStorage'].map(
    (method) => core.calls.findLast(([called]) => called === method)[1].input
  );
  assert.deepEqual(inputs[0], inputs[1]);
  assert.deepEqual(inputs[1].ids, ['m1']);
});

const listed = (page) =>
  [...page.dialog().querySelectorAll('.clean-item')].map((row) => [
    row.querySelector('.clean-item-name').textContent,
    row.querySelector('.clean-item-note').textContent,
    row.querySelector('input').checked,
  ]);

/** The id of a thing: another one with everything it is like. */
const idOf = (subject, like = 'first') => `${like} ${subject}`;

test('a list measured anew under the open popup shows each item once, and never makes the choice for the person', async (t) => {
  const merged = { detail: { merged: true } };
  const tree = (name, bytes, rest = merged, like) =>
    storageItem(idOf(name, like), 'worktrees', bytes, { subject: name, name, ...rest });
  const core = fakeStorageCore([
    tree('w1', 8 * GB),
    tree('w2', 4 * GB, { ...merged, inUse: 'running' }),
    tree('w3', 2 * GB),
    tree('w4', 1 * GB),
    tree('w6', 256 * MB),
  ]);
  const change = (name, ...now) => {
    core.held.delete(idOf(name));
    if (now.length) core.held.set(idOf(name, now[2]), tree(name, ...now));
  };
  core.measure(true);
  const page = await open(t, core);
  await page.click(button(page.row('Worktrees')));
  await page.click(page.item('w3').querySelector('input'));
  assert.equal(page.title(), 'Clean up 3 items · 9.3 GB');

  change('w1', 512 * MB, { safe: false, detail: { uncommitted: 1, merged: true } }, 'dirty');
  change('w2', 4 * GB, merged);
  change('w3', 2 * GB, merged, 'later');
  change('w6');
  core.held.set(idOf('w5'), tree('w5', 6 * GB));
  await page.tell(() => core.measure(false));
  assert.equal(page.title(), 'Clean up 1 item · 1 GB 1 new item');
  assert.deepEqual(listed(page), [
    ['Select all', '', false],
    ['w1', 'Uncommitted · Changed since', false],
    ['w2', 'Merged · Changed since', false],
    ['w3', 'Merged · Changed since', false],
    ['w4', 'Merged', true],
    ['w6', 'Changed since', false],
    ['1 new item', '', false],
    ['w5', 'Merged', false],
  ]);
  assert.equal(page.item('w1').querySelector('.clean-item-size').textContent, '512 MB');
  assert.equal(page.item('w6').querySelector('input').getAttribute('aria-disabled'), 'true', 'it is gone');
  await page.click(page.item('w1').querySelector('input'));
  await page.click(page.submit());
  assert.match(page.questions[0], /Uncommitted files: 1$/);
  assert.deepEqual(cleaned(core), [[idOf('w1', 'dirty'), idOf('w4')]]);
});

test('"Select all" covers what was there when it was pressed', async (t) => {
  const core = fakeStorageCore([
    storageItem('c1', 'conversations', 3 * MB),
    storageItem('c2', 'conversations', 2 * MB, { inUse: 'running' }),
  ]);
  core.measure(true);
  const page = await open(t, core);
  await page.click(button(page.row('Conversation history')));
  await page.click(page.item('Select all').querySelector('input'));
  core.held.set('c2', storageItem('c2', 'conversations', 2 * MB));
  core.held.set('c3', storageItem('c3', 'conversations', 1 * MB));
  await page.tell(() => core.measure(false));
  assert.equal(page.title(), 'Clean up 1 item · 3 MB 1 new item');
  assert.equal(page.item('Select all').querySelector('input').indeterminate, true);
  await page.click(page.item('Select all').querySelector('input'));
  assert.equal(page.title(), 'Clean up 3 items · 6 MB 1 new item', 'pressed again it covers the new ones too');
});

test('over all kinds the new ones stand apart by kind, and a list read in part calls no unread row new', async (t) => {
  const conversation = (at, bytes, like) =>
    storageItem(idOf(`c${at}`, like), 'conversations', bytes, { subject: `c${at}`, name: `c${at}` });
  const items = Array.from({ length: 700 }, (_, at) => conversation(at, (900 - at) * MB));
  const core = fakeStorageCore([storageItem('t1', 'temporary', 5 * MB), ...items]);
  core.measure(true);
  const page = await open(t, core);
  sizeRows(page.window);
  await page.click(button(page.row('Total')));
  core.held.set('w1', storageItem('w1', 'worktrees', 4 * MB, { detail: { merged: true } }));
  await page.tell(() => core.measure(false));
  assert.deepEqual(listed(page), [
    ['Temporary files', '', true],
    ['t1', '', true],
    ['1 new item · Worktrees', '', false],
    ['w1', 'Merged', false],
  ]);
  await page.click(page.dialog().querySelector('footer button'));
  await page.tell(() => core.measure(true));
  await page.click(button(page.row('Conversation history')));
  core.held.delete(idOf('c1'));
  core.held.set(idOf('c1', 'later'), conversation(1, MB, 'later'));
  await page.tell(() => core.measure(false));
  assert.equal(page.title(), 'Clean up 0 items · 0 B');
  const second = () => [
    listed(page)[2],
    page.item('c1').querySelector('.clean-item-size').textContent,
    page.item('c1').querySelector('input').getAttribute('aria-disabled'),
  ];
  assert.deepEqual(second(), [['c1', 'Changed since', false], '899 MB', 'true'], 'as it is now has not been read yet');
  await page.click(page.item('Select all').querySelector('input'));
  assert.deepEqual(second(), [['c1', 'Changed since', false], '1 MB', null], 'read, it takes the same place');
  assert.match(page.title(), /^Clean up 699 items/);
});

test('Shift checks the range between two presses, the arrows walk, Ctrl+A checks everything', async (t) => {
  const items = Array.from({ length: 6 }, (_, at) => storageItem(`c${at}`, 'conversations', (9 - at) * MB));
  const core = fakeStorageCore(items);
  const page = await open(t, core);
  await page.click(button(page.row('Conversation history')));
  const box = (name) => page.item(name).querySelector('input');
  await page.click(box('c1'));
  await page.click(box('c4'), { shiftKey: true });
  assert.equal(page.title(), 'Clean up 4 items · 26 MB');
  assert.deepEqual(
    items.map(({ id }) => checked(page.item(id))),
    [false, true, true, true, true, false]
  );
  assert.equal(page.dialog().querySelectorAll('.clean-list input[tabindex="0"]').length, 1);
  await act(async () => box('Select all').focus());
  await page.press('ArrowDown');
  await page.press('ArrowDown');
  assert.equal(document.activeElement, box('c1'));
  assert.equal(box('c1').tabIndex, 0);
  await page.press('ArrowUp');
  assert.equal(document.activeElement, box('c0'));
  await act(async () => page.dialog().focus());
  await page.press('a', { ctrlKey: true });
  assert.equal(page.title(), 'Clean up 6 items · 39 MB', 'from anywhere in the popup');
});

test('a list of thousands mounts the rows in view, and "Select all" takes as many as one run does and tells the rest', async (t) => {
  const items = Array.from({ length: 5200 }, (_, at) => storageItem(`c${at}`, 'conversations', 5200 - at));
  const core = fakeStorageCore(items);
  const page = await open(t, core);
  sizeRows(page.window);
  await page.click(button(page.row('Conversation history')));
  const lists = () => core.calls.filter(([method]) => method === 'storage/listStorageItems').length;
  assert.equal(lists(), 1);
  await page.click(page.item('Select all').querySelector('input'));
  assert.equal(lists(), 12, 'the other 5100, 500 at a time');
  assert.match(page.title(), /^Clean up 5000 items .*200 more items$/);
  assert.ok(page.dialog().querySelectorAll('.clean-item').length < 100);
  assert.equal(page.submit().disabled, false);
  await page.click(page.submit());
  assert.equal(cleaned(core)[0].length, 5000);
  await page.tell(() => core.step({ state: 'completed', done: 5000, freedBytes: MB }));
  assert.match(page.row('Conversation history').querySelector('.storage-freed').textContent, /200 more items$/);
});

test("another device's deletion shows in the row of its kind, and its end is told once", async (t) => {
  const core = fakeStorageCore(disk());
  const page = await open(t, core);
  const run = { runId: 'elsewhere', kind: 'media', total: 4, done: 1, startedAt: 1_800_000_000_000 };
  await page.tell(() => core.step({ ...run, state: 'running' }));
  const pictures = () => page.row('Images and video');
  assert.equal(pictures().querySelector('[role="progressbar"]').getAttribute('aria-valuenow'), '25');
  assert.equal(button(page.row('Total')).disabled, true);
  await page.tell(() => core.step({ state: 'completed', done: 4, freedBytes: GB }));
  assert.equal(pictures().querySelector('.storage-freed').textContent, '1 GB freed');
  await page.leave();
  await page.mount();
  assert.equal(pictures().querySelector('.storage-freed'), null);
});

test('a run already at work elsewhere is not joined by a second one; the popup says so', async (t) => {
  const core = fakeStorageCore(disk());
  const page = await open(t, core);
  await page.click(button(page.row('Total')));
  await core.answers['storage/cleanStorage']({ input: { ids: ['x'] } });
  await page.click(page.submit());
  assert.match(page.dialog().textContent, /Another cleanup is running\./);
  assert.equal(button(page.row('Total')).textContent, 'Cancel');
});

test('what the core said while the connection was away is read again', async (t) => {
  const core = fakeStorageCore(disk());
  const page = await open(t, core);
  core.held.delete('w2');
  await page.tell(() => core.reconnect());
  assert.equal(page.row('Worktrees').querySelector('.storage-size').textContent, '4 GB');
});
