import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';
import { SessionDiffPane } from './SessionDiffPane.tsx';
import { requestSessionDiffFile } from './session-diff-focus.ts';
const h = React.createElement;
const patchFor = (path) => `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-a\n+b\n`;

const sectionPaths = (view) =>
  [...view.document.querySelectorAll('.session-diff-section')].map((section) => section.dataset.sessionDiffPath);

/** Picks a ⋯ item of the panel's header row by its label. */
async function pickMenu(document, label) {
  await act(async () => document.querySelector('.session-diff-header .dock-header-more').click());
  const item = [...document.querySelectorAll('.dock-header-menu button')].find(
    (button) => button.textContent === label
  );
  await act(async () => item.click());
}

async function mountPane(t, sessionId, paths) {
  const { dom, document, root } = installTestDom(t, {
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'MouseEvent'],
    rootId: 'root',
  });
  const reads = [];
  dom.window.mixdogDesktop = {
    invokeCapability: async (request) => {
      if (request.capability === 'getSessionReviewDiff') reads.push(request);
      if (request.capability !== 'getSessionReviewDiff') return { value: null };
      return {
        value: {
          supported: true,
          files: paths.map((path) => ({ path, status: 'M', additions: 1, deletions: 1, binary: false })),
          patch: paths.map(patchFor).join(''),
        },
      };
    },
  };
  await act(async () => root.render(h(SessionDiffPane, { sessionId, active: true, onClose() {} })));
  await waitFor(() => document.querySelectorAll('.session-diff-section').length === paths.length);
  return { dom, document, reads, q: (selector) => document.querySelector(selector) };
}

test('a file request opens that one file in its own file-diff tab; ⋯ Changes list shows every file', async (t) => {
  const view = await mountPane(t, 'sd-focus', ['src/a.ts', 'src/b.ts', 'src/c.ts']);
  assert.deepEqual(sectionPaths(view), ['src/a.ts', 'src/b.ts', 'src/c.ts']);
  assert.equal(view.q('[data-session-diff-tab]'), null);
  const readsBefore = view.reads.length;
  await act(async () => requestSessionDiffFile('sd-focus', 'src/b.ts'));
  await waitFor(() => view.q('.session-diff-section .inline-diff') && view.q('[data-session-diff-tab="src/b.ts"]'));
  // No change signal moved: the open adopts the settled result, no re-read.
  assert.equal(view.reads.length, readsBefore);
  const tab = view.q('[data-session-diff-tab="src/b.ts"]');
  assert.ok(tab.classList.contains('is-active'));
  assert.equal(tab.textContent, 'b.ts');
  assert.deepEqual(sectionPaths(view), ['src/b.ts']);
  assert.ok(view.q('.session-diff-section .inline-diff'));
  assert.equal(view.q('.session-diff-notice'), null);
  // A second file adds a second tab; the first stays.
  await act(async () => requestSessionDiffFile('sd-focus', 'src/c.ts'));
  await waitFor(() => view.q('[data-session-diff-tab="src/c.ts"]') && sectionPaths(view).join() === 'src/c.ts');
  assert.deepEqual(
    [...view.document.querySelectorAll('[data-session-diff-tab]')].map((entry) => entry.dataset.sessionDiffTab),
    ['src/b.ts', 'src/c.ts']
  );
  assert.deepEqual(sectionPaths(view), ['src/c.ts']);
  assert.equal(view.q('[data-session-diff-changes-tab]'), null, 'file diffs never share the Changes strip');
  // ⋯ Changes list shows every file again, under its one Changes tab.
  await pickMenu(view.document, 'Changes list');
  assert.deepEqual(sectionPaths(view), ['src/a.ts', 'src/b.ts', 'src/c.ts']);
  assert.ok(view.q('[data-session-diff-changes-tab]').classList.contains('is-active'));
  assert.equal(view.q('[data-session-diff-tab]'), null);
  // Choosing a file (its name) in the list moves to the file-diff panel; its strip keeps the open files.
  await act(async () =>
    view.q('.session-diff-section[data-session-diff-path="src/b.ts"] .session-diff-section-title').click()
  );
  assert.deepEqual(sectionPaths(view), ['src/b.ts']);
  assert.ok(view.q('[data-session-diff-tab="src/b.ts"]').classList.contains('is-active'));
  assert.ok(view.q('[data-session-diff-tab="src/c.ts"]'));
  // Closing a file tab drops it.
  await act(async () => view.q('[data-session-diff-tab="src/b.ts"] .browser-tab-close').click());
  assert.equal(view.q('[data-session-diff-tab="src/b.ts"]'), null);
});
test('a complete runtime set is final: transcript edits never resurrect an undone file, and fill only unmeasured rows', async (t) => {
  const { dom, document, root } = installTestDom(t, {
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'MouseEvent'],
    rootId: 'root',
  });
  const outside = 'C:/Users/me/Temp/outside/outside-note.txt';
  dom.window.mixdogDesktop = {
    invokeCapability: async (request) =>
      request.capability === 'getSessionReviewDiff'
        ? {
            value: {
              supported: true,
              authoritative: true,
              complete: true,
              files: [{ path: outside, status: 'A', additions: 0, deletions: 0, unmeasured: true, reason: 'x' }],
              patch: '',
            },
          }
        : { value: null },
  };
  const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
  const write = (id, path, content) => ({
    id,
    kind: 'tool',
    name: 'write',
    args: { file_path: path, content },
    result: 'Created',
  });
  defaultSessionLaneStore.apply({
    sessionId: 'sd-final',
    frameSource: 'live',
    snapshot: {
      sessionId: 'sd-final',
      contentRevision: 1,
      // undone.txt was written and then undone: the runtime no longer lists it.
      items: [write('w1', outside, 'Single line of text'), write('w2', 'undone.txt', 'a\nb')],
    },
  });
  await act(async () => root.render(h(SessionDiffPane, { sessionId: 'sd-final', active: true, onClose() {} })));
  await waitFor(
    () => document.querySelector('.session-diff-summary-line .session-diff-scope')?.title === '1 file changed'
  );
  const rows = [...document.querySelectorAll('.session-diff-section')];
  assert.equal(rows.length, 1);
  assert.match(rows[0].querySelector('.diff-stats').textContent, /\+1/);
  assert.equal(document.querySelector('.session-diff-summary-line .session-diff-scope').title, '1 file changed');
});
test('a request with its root opens the matching file when two roots both hold x.txt', async (t) => {
  const view = await mountPane(t, 'sd-roots', ['C:/r1/x.txt', 'C:/r2/x.txt']);
  await act(async () => requestSessionDiffFile('sd-roots', 'x.txt', 'C:\\r2'));
  await waitFor(() => sectionPaths(view).join() === 'C:/r2/x.txt');
  assert.equal(view.q('.session-diff-notice'), null);
  assert.deepEqual(sectionPaths(view), ['C:/r2/x.txt']);
});
