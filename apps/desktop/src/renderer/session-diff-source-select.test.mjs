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

test('the source menu lists the conversation sources apart from Git’s; choosing one persists it and lists its own files', async (t) => {
  const reviews = [];
  const view = await mountGitSourcePane(t, reviews, []);
  const trigger = view.q('.session-diff-source-select .mx-select-trigger');
  await act(async () =>
    trigger.dispatchEvent(new view.window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
  );
  const options = [...view.document.querySelectorAll('.mx-menu [role="option"]')];
  assert.deepEqual(
    options.map((option) => option.textContent),
    ['Last turn', 'Current session', 'This branch', 'Uncommitted', 'Unstaged', 'Staged']
  );
  // The conversation's sources stand apart: one rule between them and Git's.
  const separators = [...view.document.querySelectorAll('.mx-menu [role="separator"]')];
  assert.equal(separators.length, 1);
  assert.equal(separators[0].previousElementSibling, options[1]);
  assert.equal(separators[0].nextElementSibling, options[2]);
  await act(async () => options[2].click());
  await view.settle();
  assert.equal(view.window.localStorage.getItem('mixdog.session-changes-source.v1'), 'branch');
  assert.deepEqual(reviews, ['uncommitted', 'branch']);
  assert.equal(view.q('.utility-dock-empty').textContent, 'No branch changes.');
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

test('a capped set draws only the selected file (default: first); a header click selects another', async (t) => {
  const paths = Array.from({ length: 130 }, (_, index) => `src/f${String(index).padStart(3, '0')}.ts`);
  const batches = [];
  const view = await mountPane(
    t,
    {
      gitReview: async () => ({
        repository: true,
        root: 'C:/capped-pane',
        base: 'HEAD',
        files: paths.map((path) => ({ path, status: 'M', additions: 1, deletions: 1, untracked: false })),
      }),
      gitReviewDiffs: async (_cwd, files) => {
        batches.push(files.map((file) => file.path));
        return { patches: files.map((file) => ({ path: file.path, patch: patchFor(file.path) })), omitted: [] };
      },
      invokeCapability: async () => ({ value: null }),
    },
    { sessionId: 'pane-capped', cwd: 'C:/capped-pane' }
  );
  // The stack mounts the files near its viewport: scroll a folded (34px)
  // header into it before reading it.
  const section = (path) => {
    const stack = view.q('.session-diff-stack');
    act(() => {
      stack.scrollTop = paths.indexOf(path) * 34;
      stack.dispatchEvent(new view.window.Event('scroll'));
    });
    return view.q(`.session-diff-section[data-session-diff-path="${path}"]`);
  };
  assert.equal(section('src/f000.ts').getAttribute('aria-setsize'), '130', 'every file is in the list');
  assert.deepEqual(batches, [['src/f000.ts']], 'only the first file is read');
  assert.equal(view.document.querySelectorAll('.session-diff-section .inline-diff').length, 1);
  assert.ok(section('src/f000.ts').querySelector('.inline-diff'));
  assert.equal(section('src/f050.ts').dataset.collapsed, 'true', 'the others show their header only');
  await act(async () => section('src/f050.ts').querySelector('.session-diff-collapse').click());
  await view.settle();
  assert.deepEqual(batches.slice(1), [['src/f050.ts']]);
  assert.ok(section('src/f050.ts').querySelector('.inline-diff'));
  assert.equal(view.document.querySelectorAll('.session-diff-section .inline-diff').length, 1);
  assert.equal(section('src/f000.ts').querySelector('.inline-diff'), null);
});

test('an uncapped set reads all patches in one batch; deleted files start folded; a too-large file offers Open in editor', async (t) => {
  const batches = [];
  const opened = [];
  const view = await mountPane(
    t,
    {
      gitReview: async () => ({
        repository: true,
        root: 'C:/eager-pane',
        base: 'HEAD',
        files: [
          { path: 'a.ts', status: 'M', additions: 1, deletions: 1, untracked: false },
          { path: 'gone.ts', status: 'D', additions: 0, deletions: 3, untracked: false },
          { path: 'long.txt', status: 'M', additions: 1, deletions: 0, untracked: false },
        ],
      }),
      gitReviewDiffs: async (_cwd, files) => {
        batches.push(files.map((file) => file.path));
        // One changed line past 1 MiB.
        const long = `diff --git a/long.txt b/long.txt\n--- a/long.txt\n+++ b/long.txt\n@@ -0,0 +1 @@\n+${'y'.repeat(1024 * 1024 + 1)}\n`;
        const patches = files.map((file) => ({
          path: file.path,
          patch: file.path === 'long.txt' ? long : patchFor(file.path),
        }));
        return { patches, omitted: [] };
      },
      invokeCapability: async () => ({ value: null }),
    },
    { sessionId: 'pane-eager', cwd: 'C:/eager-pane', onOpenFile: (path) => opened.push(path) }
  );
  const section = (path) => view.q(`.session-diff-section[data-session-diff-path="${path}"]`);
  assert.deepEqual(batches, [['a.ts', 'gone.ts', 'long.txt']], 'one batch, every file');
  assert.ok(section('a.ts').querySelector('.inline-diff'));
  assert.equal(section('gone.ts').dataset.collapsed, 'true', 'a deleted file starts folded');
  assert.equal(section('long.txt').querySelector('.inline-diff'), null);
  assert.match(section('long.txt').textContent, /This file is too large to display here\./);
  await act(async () => section('long.txt').querySelector('.session-diff-open-in-editor').click());
  assert.deepEqual(opened, ['long.txt']);
});

test('a file with no text difference lists as a folded row; its notice shows only once it is opened', async (t) => {
  const view = await mountPane(
    t,
    {
      gitReview: async () => ({
        repository: true,
        root: 'C:/plain-rows',
        base: 'HEAD',
        files: [
          { path: 'scripts/load.mjs', status: 'A', additions: 471, deletions: 0, untracked: true },
          { path: 'items.pkl', status: 'A', additions: 0, deletions: 0, untracked: true },
          { path: 'signature.rs', status: 'A', additions: 0, deletions: 0, untracked: true },
        ],
      }),
      gitReviewDiffs: async (_cwd, files) => ({
        patches: files.map((file) => ({
          path: file.path,
          patch: file.path === 'scripts/load.mjs' ? patchFor(file.path) : '',
        })),
        omitted: [],
      }),
      invokeCapability: async () => ({ value: null }),
    },
    { sessionId: 'pane-plain-rows', cwd: 'C:/plain-rows' }
  );
  const section = (path) => view.q(`.session-diff-section[data-session-diff-path="${path}"]`);
  assert.ok(section('scripts/load.mjs').querySelector('.inline-diff'));
  for (const path of ['items.pkl', 'signature.rs']) {
    assert.equal(section(path).dataset.collapsed, 'true', `${path} starts folded`);
    assert.equal(section(path).querySelector('.inline-diff-empty'), null);
  }
  assert.doesNotMatch(view.q('.session-diff-stack').textContent, /No textual differences\./);
  await act(async () => section('items.pkl').querySelector('.session-diff-collapse').click());
  assert.match(section('items.pkl').textContent, /No textual differences\./);
  assert.equal(section('signature.rs').dataset.collapsed, 'true');
});

test('a folder that is not a Git repository shows no source picker and the session text', async (t) => {
  const view = await mountPane(
    t,
    {
      gitReview: async () => ({ repository: false, root: '', base: '', files: [] }),
      invokeCapability: async (request) => ({
        value:
          request.capability === 'getSessionReviewDiff'
            ? { supported: true, authoritative: true, complete: true, files: [], patch: '' }
            : null,
      }),
    },
    { sessionId: 'pane-plain', cwd: 'C:/pane-plain' }
  );
  assert.equal(view.q('.session-diff-source-select'), null);
  assert.equal(view.q('.utility-dock-empty').textContent, 'No changes from this session.');
});
