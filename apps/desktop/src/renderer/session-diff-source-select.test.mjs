import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { SessionDiffPane } from './SessionDiffPane.tsx';

const h = React.createElement;
const patchFor = (path) => `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-a\n+b\n`;

async function mountPane(t, desktop, props) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.after(() => t.mock.timers.reset());
  const view = installTestDom(t, {
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'MouseEvent', 'KeyboardEvent'],
    rootId: 'root',
  });
  view.window.mixdogDesktop = desktop;
  // Landed file patches are announced in one batch per 100ms.
  const settle = async () => {
    await act(async () => {
      await new Promise((resolve) => setImmediate(resolve));
    });
    await act(async () => {
      t.mock.timers.tick(150);
      await new Promise((resolve) => setImmediate(resolve));
    });
  };
  await act(async () => view.root.render(h(SessionDiffPane, { active: true, onClose() {}, ...props })));
  await settle();
  return { ...view, settle, q: (selector) => view.document.querySelector(selector) };
}

function mountGitSourcePane(t, reviews, diffs) {
  return mountPane(
    t,
    {
      gitReview: async (_cwd, source) => {
        reviews.push(source);
        const files =
          source === 'branch' ? [] : [{ path: 'src/a.ts', status: 'M', additions: 1, deletions: 1, untracked: false }];
        return { repository: true, root: 'C:/pane-repo', base: 'HEAD', files };
      },
      gitReviewDiff: async (cwd, path, untracked, source) => {
        diffs.push([cwd, path, untracked, source]);
        return patchFor(path);
      },
      invokeCapability: async () => ({ value: null }),
    },
    { sessionId: 'pane-git', cwd: 'C:/pane-repo' }
  );
}

test('a Git root opens the Changes body with its base picker and totals, and reads the open file from that source', async (t) => {
  const diffs = [];
  const view = await mountGitSourcePane(t, [], diffs);
  const line = view.q('.session-diff-summary-line');
  const select = line.querySelector('.session-diff-source-select');
  assert.ok(select, 'the base picker is the body’s first line');
  assert.equal(line.lastElementChild, line.querySelector('.session-diff-scope'), 'the totals follow it');
  assert.equal(line.querySelector('.session-diff-scope').textContent, '+1−1');
  // The same base is a ⋯ item whose submenu holds the sources.
  await act(async () => view.q('.session-diff-header .dock-header-more').click());
  const base = [...view.document.querySelectorAll('.dock-header-menu button')].find((item) =>
    item.textContent.startsWith('Comparison base')
  );
  assert.match(base.textContent, /Uncommitted/);
  await act(async () => base.click());
  assert.ok(
    [...view.document.querySelectorAll('.dock-header-menu button')].some(
      (item) => item.textContent === 'This branch' && item.getAttribute('aria-checked') === 'false'
    )
  );
  await act(async () => view.document.dispatchEvent(new view.window.KeyboardEvent('keydown', { key: 'Escape' })));
  const trigger = select.querySelector('.mx-select-trigger');
  assert.equal(trigger.getAttribute('aria-label'), 'Changes source');
  assert.equal(trigger.dataset.tooltip, 'Compared with HEAD');
  assert.equal(select.querySelector('.mx-select-value').textContent, 'Uncommitted');
  // The open file read its own patch, lazily, from the same source.
  assert.deepEqual(diffs, [['C:/pane-repo', 'src/a.ts', false, 'uncommitted']]);
  assert.ok(view.q('.session-diff-section .inline-diff'));
});

test('a Git row opens against the repository root when the project is a subdirectory of it', async (t) => {
  const opened = [];
  const view = await mountPane(
    t,
    {
      gitReview: async () => ({
        repository: true,
        root: 'C:/mono',
        base: 'HEAD',
        files: [
          { path: 'packages/app/src/a.ts', status: 'M', additions: 1, deletions: 1, untracked: false },
          { path: 'docs/readme.md', status: 'M', additions: 1, deletions: 1, untracked: false },
        ],
      }),
      gitReviewDiff: async (_cwd, path) => patchFor(path),
      invokeCapability: async () => ({ value: null }),
    },
    { sessionId: 'pane-subdir', cwd: 'C:\\mono\\packages\\app', onOpenFile: (path) => opened.push(path) }
  );
  const buttons = [...view.document.querySelectorAll('.session-diff-section .session-diff-open')];
  assert.equal(buttons.length, 2);
  await act(async () => {
    for (const button of buttons) button.click();
  });
  // In the project: project-relative; elsewhere in the repository: absolute.
  assert.deepEqual(opened, ['src/a.ts', 'C:/mono/docs/readme.md']);
});
