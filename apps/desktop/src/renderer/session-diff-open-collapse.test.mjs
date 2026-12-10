import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { SessionDiffPane } from './SessionDiffPane.tsx';
import { PHONE_UA } from './test-support/phone-pane-dom.mjs';

const h = React.createElement;
const OUTSIDE = 'C:/Temp/outside/outside-note.txt';
const patchFor = (path) => `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-a\n+b\n`;

const FILES = [
  { path: 'note.txt', status: 'M', additions: 1, deletions: 1 },
  { path: 'gone.txt', status: 'D', additions: 0, deletions: 1 },
  { path: OUTSIDE, status: 'A', additions: 1, deletions: 0 },
];

/** `listed()`: the files the session's diff answers with at each read. */
async function mount(t, sessionId, extra = {}, { phone = false, listed = () => FILES } = {}) {
  const { dom, document, root } = installTestDom(t, {
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'MouseEvent'],
    rootId: 'root',
  });
  if (phone) {
    Object.defineProperty(dom.window.navigator, 'userAgent', { configurable: true, get: () => PHONE_UA });
    document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  }
  dom.window.mixdogDesktop = {
    invokeCapability: async (request) => {
      if (request.capability !== 'getSessionReviewDiff') return { value: null };
      const files = listed();
      return {
        value: {
          supported: true,
          authoritative: true,
          complete: true,
          files,
          patch: files.map((file) => patchFor(file.path)).join(''),
        },
      };
    },
  };
  await act(async () => root.render(h(SessionDiffPane, { sessionId, active: true, onClose() {}, ...extra })));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 30)));
  const section = (path) =>
    [...document.querySelectorAll('.session-diff-section')].find((s) => s.dataset.sessionDiffPath === path);
  return { document, section };
}

test('the open button opens in-project and outside files; deleted files are disabled', async (t) => {
  const opened = [];
  const view = await mount(t, 'sd-open', { onOpenFile: (path) => opened.push(path) });
  assert.equal(view.document.querySelector('.side-file-status-row'), null, 'the Changes view draws no editor footer');
  const click = (el) => act(async () => el.click());
  await click(view.section('note.txt').querySelector('.session-diff-open'));
  await click(view.section(OUTSIDE).querySelector('.session-diff-open'));
  assert.deepEqual(opened, ['note.txt', OUTSIDE]);
  const gone = view.section('gone.txt');
  assert.equal(gone.querySelector('.session-diff-open').disabled, true);
  assert.equal(gone.querySelector('.session-diff-open').dataset.tooltip, 'Deleted files cannot be opened');
  await click(gone.querySelector('.session-diff-open'));
  assert.equal(opened.length, 2);
});

test('only the fold control folds a file; its name enters the file-diff panel; opening does not toggle', async (t) => {
  const opened = [];
  const view = await mount(t, 'sd-collapse', { onOpenFile: (path) => opened.push(path) });
  assert.ok(view.section('note.txt').querySelector('.inline-diff'));
  await act(async () => view.section('note.txt').querySelector('.session-diff-collapse').click());
  assert.equal(view.section('note.txt').dataset.collapsed, 'true');
  assert.equal(view.section('note.txt').querySelector('.inline-diff'), null);
  assert.ok(view.section(OUTSIDE).querySelector('.inline-diff'));
  await act(async () => view.section('note.txt').querySelector('.diff-stats').click());
  assert.equal(view.section('note.txt').dataset.collapsed, 'true', 'the counts do not fold');
  await act(async () => view.section('note.txt').querySelector('.session-diff-collapse').click());
  assert.ok(view.section('note.txt').querySelector('.inline-diff'));
  // The open button opens the file without folding the row.
  await act(async () => view.section('note.txt').querySelector('.session-diff-open').click());
  assert.deepEqual(opened, ['note.txt']);
  assert.ok(view.section('note.txt').querySelector('.inline-diff'));
  // The name chooses the file: its own diff panel.
  await act(async () => view.section('note.txt').querySelector('.session-diff-row-name').click());
  assert.deepEqual(stripTabs(view.document), ['note.txt']);
  assert.deepEqual(
    [...view.document.querySelectorAll('.session-diff-section')].map((section) => section.dataset.sessionDiffPath),
    ['note.txt']
  );
});

/** Picks a ⋯ item of the panel's header row by its label. */
async function pickMenu(document, label) {
  await act(async () => document.querySelector('.session-diff-header .dock-header-more').click());
  const item = [...document.querySelectorAll('.dock-header-menu button')].find(
    (button) => button.textContent === label
  );
  await act(async () => item.click());
}

const stripTabs = (document) =>
  [...document.querySelectorAll('.session-diff-header [role="tab"]')].map((tab) => tab.textContent);

test('the Changes panel and the file-diff panel never share a strip, and side file tabs join neither', async (t) => {
  const view = await mount(t, 'sd-tabs', {
    fileTabs: { tabs: [{ key: 'k1', name: 'readme.md', title: 'readme.md' }], onSelect() {}, onClose() {} },
  });
  assert.deepEqual(stripTabs(view.document), ['Changes'], 'the list: one ordinary Changes tab');
  // Choosing a file (its name) in the list moves to its file-diff panel.
  await act(async () => view.section('note.txt').querySelector('.session-diff-section-title').click());
  assert.deepEqual(stripTabs(view.document), ['note.txt'], 'a file: only file-diff tabs');
  assert.equal(view.document.querySelector('.session-diff-header .browser-tab.is-active').textContent, 'note.txt');
  // The body's first line names the file; ⋯ goes back to the list.
  assert.match(view.document.querySelector('.session-diff-file-band').textContent, /note\.txt/);
  await pickMenu(view.document, 'Changes list');
  assert.deepEqual(stripTabs(view.document), ['Changes']);
  assert.equal(view.section('gone.txt') !== undefined, true, 'every file is listed again');
});

test('a focused diff whose file leaves the comparison gives way to another diff tab, then to the list', async (t) => {
  let listed = FILES;
  const view = await mount(t, 'sd-left', {}, { listed: () => listed });
  const { requestSessionDiffFile } = await import('./session-diff-focus.ts');
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 30)));
  await act(async () => requestSessionDiffFile('sd-left', OUTSIDE));
  await settle();
  await act(async () => requestSessionDiffFile('sd-left', 'note.txt'));
  await settle();
  await pickMenu(view.document, 'Changes list');
  await act(async () => view.document.querySelector('[data-session-diff-changes-tab] .browser-tab-close').click());
  await act(async () => view.document.querySelector('[data-session-diff-tab="note.txt"] .browser-tab-select').click());
  assert.deepEqual(stripTabs(view.document), ['outside-note.txt', 'note.txt']);
  // note.txt is reverted: the read no longer lists it.
  listed = FILES.filter((file) => file.path !== 'note.txt');
  await pickMenu(view.document, 'Refresh');
  await settle();
  assert.deepEqual(stripTabs(view.document), ['outside-note.txt']);
  assert.equal(
    view.document.querySelector('.session-diff-header .browser-tab.is-active')?.textContent,
    'outside-note.txt'
  );
  assert.ok(view.section(OUTSIDE)?.querySelector('.inline-diff'), 'the remaining diff is drawn');
  listed = FILES.filter((file) => file.path === 'gone.txt');
  await pickMenu(view.document, 'Refresh');
  await settle();
  assert.deepEqual(stripTabs(view.document), ['Changes'], 'no diff tab left: the list');
  assert.ok(view.section('gone.txt'));
});

test('the phone file-diff sheet also offers Changes list, back to the list without closing the diff tab', async (t) => {
  const view = await mount(t, 'sd-phone-list', {}, { phone: true });
  const { requestSessionDiffFile } = await import('./session-diff-focus.ts');
  await act(async () => requestSessionDiffFile('sd-phone-list', 'note.txt'));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 30)));
  assert.deepEqual(stripTabs(view.document), ['note.txt']);
  await act(async () => view.document.querySelector('.session-diff-header .dock-header-more').click());
  const sheet = view.document.querySelector('.dock-header-menu[data-phone-sheet]');
  assert.ok(sheet, '⋯ opens the phone sheet');
  const item = [...sheet.querySelectorAll('button')].find((button) => button.textContent === 'Changes list');
  await act(async () => item.click());
  assert.deepEqual(stripTabs(view.document), ['Changes']);
  assert.ok(view.section('gone.txt'), 'every file is listed again');
});

test('closing the last diff tab with an editor tab left selects that editor tab, not Changes', async (t) => {
  const calls = [];
  const view = await mount(t, 'sd-last-diff', {
    fileTabs: {
      tabs: [{ key: 'k1', name: 'note.txt', title: 'note.txt' }],
      onSelect: (key) => calls.push(['select', key]),
      onClose: (key) => calls.push(['close', key]),
    },
  });
  const { requestSessionDiffFile } = await import('./session-diff-focus.ts');
  await act(async () => requestSessionDiffFile('sd-last-diff', 'note.txt'));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 30)));
  assert.ok(view.document.querySelector('[data-session-diff-tab="note.txt"]'), 'the file opened in its own Diff tab');
  assert.equal(
    view.document.querySelector('.side-file-status-row'),
    null,
    'an individual Diff tab draws no editor footer'
  );
  // Close Changes (a diff tab is open), then the last diff tab.
  await pickMenu(view.document, 'Changes list');
  await act(async () => view.document.querySelector('[data-session-diff-changes-tab] .browser-tab-close').click());
  calls.length = 0;
  await act(async () => view.document.querySelector('[data-session-diff-tab="note.txt"] .browser-tab-close').click());
  assert.deepEqual(calls, [['select', 'k1']]);
  assert.equal(view.document.querySelector('[data-session-diff-changes-tab]'), null);
});
