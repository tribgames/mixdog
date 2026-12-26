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
  storageItem('w3', 'worktrees', 1 * GB, { safe: false, detail: { uncommitted: 2, merged: false } }),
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
  const dialog = () => document.querySelector('.clean-dialog');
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
    title: () => dialog().querySelector('h3').textContent,
    submit: () => dialog().querySelector('footer .primary'),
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

const button = (row) => row.querySelector('button.settings-action');
const checked = (item) => item.querySelector('input').checked;
const cleaned = (core) =>
  core.calls.filter(([method]) => method === 'storage/cleanStorage').map(([, { input }]) => input.ids);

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
  assert.equal(document.activeElement, page.dialog().querySelector('footer button'), 'the safe answer holds the focus');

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
  await page.tell(() => core.step({ state: 'cancelled', done: 2, failures, failed: 205, finishedAt: 1 }));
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

test('work a worktree alone has is asked about before it goes all the same', async (t) => {
  const core = fakeStorageCore(disk());
  const page = await open(t, core);
  await page.click(button(page.row('Worktrees')));
  const note = (name) => page.item(name).querySelector('.clean-item-note');
  assert.deepEqual([note('w3').textContent, note('w3').dataset.merged], ['Uncommitted', undefined]);
  assert.deepEqual([note('w1').textContent, note('w1').dataset.merged], ['Merged', '']);
  await page.click(page.item('w3').querySelector('input'));
  await page.click(page.submit());
  assert.deepEqual(page.questions[0].split('\n'), [
    'Delete 2 items · 4 GB',
    "Items that can't be restored",
    'Uncommitted: 1',
  ]);
  assert.deepEqual(core.calls.at(-1)[1], { input: { ids: ['w1', 'w3'], kind: 'worktrees', force: true } });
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
  await page.press('a', { ctrlKey: true });
  assert.equal(page.title(), 'Clean up 6 items · 39 MB');
});

test('a list of thousands mounts the rows in view, and "Select all" takes as many as one run does and tells the rest', async (t) => {
  const items = Array.from({ length: 5200 }, (_, at) => storageItem(`c${at}`, 'conversations', 5200 - at));
  const core = fakeStorageCore(items);
  const page = await open(t, core);
  Object.defineProperty(page.window.HTMLElement.prototype, 'offsetHeight', {
    get() {
      return this.matches('.clean-item') ? 33 : 0;
    },
  });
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
