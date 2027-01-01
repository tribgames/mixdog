import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { root, window, document, restore } = installTestDom(null, {
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'MutationObserver', 'Event', 'CustomEvent'],
  rootId: 'root',
});
test.after(async () => {
  await act(async () => root.unmount());
  restore();
});
window.__mixdogWindowShown = true;
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLCanvasElement.prototype.getContext = () => ({ measureText: (text) => ({ width: text.length * 7 }) });

let head = 'b'.repeat(40);
const detail = (extra) => ({
  number: 7,
  title: 'The change',
  author: 'ann',
  state: 'OPEN',
  isDraft: false,
  url: 'https://github.com/o/r/pull/7',
  body: '',
  createdAt: '2020-01-01T00:00:00Z',
  updatedAt: '2020-01-01T00:00:00Z',
  baseRefName: 'main',
  headRefName: 'topic',
  headRefOid: head,
  labels: [],
  timeline: [],
  files: [{ path: 'a.ts', additions: 1, deletions: 0 }],
  reviewers: [],
  changedFiles: 1,
  additions: 1,
  deletions: 0,
  checks: { total: 1, passing: 0, pending: 1, failing: 0 },
  ...extra,
});
const patchOf = (line) => `diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1 +1 @@\n-old\n+${line}\n`;
/** Each read of the pull request and of the commit a review goes to. */
const asked = [];
/** What was sent to GitHub: the action and the commit it went to. */
const sent = [];
let answer = async () => detail();
let diffAnswer = async () => patchOf('first');
const host = {
  gitDiff: async () => '',
  ghPrView: () => {
    asked.push('detail');
    return answer();
  },
  ghPrDiff: () => {
    asked.push('diff');
    return diffAnswer();
  },
  ghPrMerge: async (_project, _number, _method, expectedHead) => void sent.push(['merge', expectedHead]),
  gitBranches: async () => [],
  githubRequest: async (_project, input) => {
    if (input.action === 'pr.review') sent.push(['review', input.sha]);
    else asked.push('commit');
    return { repo: 'o/r', data: { head: { sha: head } } };
  },
};
// Each of these panes reads the host as it is drawn, and nothing else does while the shell draws.
let hostReads = 0;
Object.defineProperty(window, 'mixdogDesktop', {
  configurable: true,
  get: () => {
    hostReads += 1;
    return host;
  },
});

const { useAppPersistentPaneSurfaces } = await import('./use-app-persistent-pane-surfaces.tsx');
const { navigationKey } = await import('./text-format.ts');
const { overrideConfirmAction } = await import('./app-confirm.tsx');

const diff = { kind: 'diff', project: 'C:/p', rel: 'a.ts', source: 'unstaged' };
const pullRequest = { kind: 'pull-request', project: 'C:/p', number: 7, mode: 'overview' };
const draft = { kind: 'new', draftId: 'd1' };
let tabs = [diff, pullRequest, draft];

function Shell({ shown }) {
  const leaf = { type: 'leaf', id: 'L1', tabs, activeKey: navigationKey(shown) };
  const { paneUtilitySurfacePortals, paneUtilityTabs } = useAppPersistentPaneSurfaces({
    paneWorkspace: { leaves: [leaf], focusedLeafId: 'L1', focusLeaf() {}, updateSelection() {} },
    workbenchWorkspace: { workspace: {} },
    fileReveal: null,
    handleFileDirty() {},
    registerEditorSaveHandle() {},
    openFileTab() {},
    latestEditorLocation: { current: null },
  });
  return [
    React.createElement(
      'div',
      { key: 'tabs' },
      paneUtilityTabs(leaf, true, () => {})
    ),
    React.createElement('div', { key: 'portals' }, paneUtilitySurfacePortals),
  ];
}

const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 60)));
const show = async (shown) => {
  await act(async () => root.render(React.createElement(Shell, { shown })));
  await settle();
};

const pane = (selector) => document.querySelector(`.workspace-pr-editor ${selector}`);
const openPullRequest = async (shown = pullRequest) => {
  await show(shown);
  for (let wait = 0; wait < 40 && !pane('h1 small'); wait += 1) await settle();
  assert.match(pane('h1').textContent, /The change/);
};
const press = (button) => act(async () => button.click());
const openTab = (name) =>
  press(
    [...document.querySelectorAll('.dock-pr-detail-tabs [role="tab"]')].find((tab) => tab.textContent.includes(name))
  );
const write = (field, text) =>
  act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(field, text);
    field.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
const mergeButton = () =>
  [...document.querySelectorAll('.dock-pr-actions button')].find((button) => /Merge/i.test(button.textContent));
const reviewButton = () => pane('.github-form-actions button');
/** Whether a review and a merge can be pressed, one and the same answer. */
const offered = () => {
  assert.equal(reviewButton().disabled, mergeButton().disabled);
  return !reviewButton().disabled;
};

test('tabs behind the shown one are not drawn as the shell draws again', async () => {
  await show(diff);
  await openPullRequest();
  await show(draft);
  hostReads = 0;
  for (let round = 0; round < 5; round += 1) {
    await act(async () => root.render(React.createElement(Shell, { shown: draft })));
  }
  assert.equal(hostReads, 0);
});

test('a pull request shown again stands as it was left and takes what changed once it is read', async () => {
  await openPullRequest();
  const field = pane('textarea');
  await write(field, 'half a comment');
  const scroller = pane('.workspace-pr-editor-scroll');
  scroller.scrollTop = 40;
  const stands = () => {
    assert.equal(pane('textarea'), field);
    assert.equal(field.value, 'half a comment');
    assert.equal(scroller.scrollTop, 40);
    assert.doesNotMatch(scroller.textContent, /Loading pull request/);
  };
  stands();
  assert.equal(offered(), true);

  await show(draft);
  asked.length = 0;
  await settle();
  assert.deepEqual(asked, [], 'hidden it reads nothing');

  let arrive;
  answer = () => new Promise((resolve) => (arrive = resolve));
  await show(pullRequest);
  assert.deepEqual(asked, ['detail']);
  stands();
  assert.equal(offered(), false, 'an action waits for the current answer');
  await act(async () =>
    arrive(
      detail({
        timeline: [
          { kind: 'comment', author: 'bo', body: 'Please wait', state: '', createdAt: '2020-01-02T00:00:00Z' },
        ],
        checks: { total: 1, passing: 0, pending: 0, failing: 1 },
      })
    )
  );
  await settle();
  assert.deepEqual(asked, ['detail', 'diff', 'commit']);
  stands();
  assert.match(scroller.textContent, /Please wait/);
  assert.equal(offered(), true);

  // The open file stays open.
  await openTab('Files changed');
  await press(pane('.dock-scm-commit-file-row'));
  await show(draft);
  answer = async () => detail({ title: 'The change, renamed' });
  await show(pullRequest);
  assert.match(pane('h1').textContent, /renamed/);
  assert.equal(pane('.dock-scm-commit-file-row').getAttribute('aria-expanded'), 'true');
});

test('detail, diff and the commit of a review or a merge are of one head', async (t) => {
  overrideConfirmAction(() => true);
  t.after(() => overrideConfirmAction(null));
  answer = async () => detail();
  await openPullRequest();
  await openTab('Files changed');
  if (pane('.dock-scm-commit-file-row').getAttribute('aria-expanded') !== 'true')
    await press(pane('.dock-scm-commit-file-row'));
  const scroller = pane('.workspace-pr-editor-scroll');
  const diffShown = async (line) => {
    for (let wait = 0; wait < 40 && !pane('.dock-scm-commit-diff').textContent.includes(line); wait += 1)
      await settle();
    assert.match(pane('.dock-scm-commit-diff').textContent, new RegExp(line));
  };
  await diffShown('first');
  const offeredMerge = () => !mergeButton().disabled;
  assert.equal(offeredMerge(), true);

  // The head moved while it was hidden, and its diff cannot be read: nothing of the new head stands beside the old.
  await show(draft);
  const old = head;
  head = 'c'.repeat(40);
  answer = async () => detail({ title: 'The change, pushed' });
  diffAnswer = () => Promise.reject(new Error('no diff'));
  await show(pullRequest);
  assert.doesNotMatch(pane('h1').textContent, /pushed/);
  await diffShown('first');
  assert.match(scroller.textContent, /Retry/);
  assert.equal(offeredMerge(), false);

  // Its details alone cannot be read: the same.
  await show(draft);
  answer = () => Promise.reject(new Error('no detail'));
  diffAnswer = async () => patchOf('second');
  await show(pullRequest);
  assert.doesNotMatch(pane('h1').textContent, /pushed/);
  await diffShown('first');
  assert.match(scroller.textContent, /Retry/);
  assert.equal(offeredMerge(), false);

  // Retry reads both, and a push between the two has them read again.
  let reads = 0;
  answer = async () => {
    reads += 1;
    if (reads > 1) return detail({ title: 'The change, pushed' });
    return detail({ title: 'The change, half pushed', headRefOid: old });
  };
  await press([...scroller.querySelectorAll('button')].find((button) => button.textContent.includes('Retry')));
  await settle();
  assert.equal(reads, 2);
  assert.match(pane('h1').textContent, /The change, pushed/);
  await diffShown('second');
  assert.doesNotMatch(scroller.textContent, /Retry/);
  assert.equal(offeredMerge(), true);

  // A push since: the review is not sent, its draft stays, and what came is read.
  await openTab('Conversation');
  await write(pane('textarea'), 'looks good');
  const submit = () =>
    act(async () =>
      pane('.github-action-form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
    );
  head = 'd'.repeat(40);
  answer = async () => detail({ title: 'The change, pushed again' });
  await submit();
  await settle();
  assert.deepEqual(sent, []);
  assert.match(pane('h1').textContent, /pushed again/);
  assert.equal(pane('textarea').value, 'looks good');
  assert.equal(offered(), true);

  await submit();
  await settle();
  await press(mergeButton());
  await settle();
  assert.deepEqual(sent, [
    ['review', head],
    ['merge', head],
  ]);
});

test('without its diff a pull request offers no review and no merge, and Refresh keeps what stands', async () => {
  const opened = { ...pullRequest, number: 8 };
  tabs = [opened, draft];
  answer = async () => detail();
  diffAnswer = () => Promise.reject(new Error('no diff'));
  await openPullRequest(opened);
  const scroller = pane('.workspace-pr-editor-scroll');
  const notice = () => scroller.textContent.includes('Retry');
  const refresh = async () => {
    await press(pane('[aria-label="Refresh pull request"]'));
    await settle();
  };
  assert.equal(notice(), true);
  assert.equal(offered(), false);
  await openTab('Files changed');
  await press(pane('.dock-scm-commit-file-row'));
  assert.equal(pane('.dock-scm-commit-diff').textContent, '');

  // The detail of a 1.5.10 core names no commit: the head is read before and after the diff, here with a push between.
  answer = async () => detail({ headRefOid: undefined });
  diffAnswer = async () => {
    const pushed = head !== 'e'.repeat(40);
    head = 'e'.repeat(40);
    return patchOf(pushed ? 'first' : 'second');
  };
  asked.length = 0;
  await refresh();
  assert.deepEqual(asked, ['detail', 'commit', 'detail', 'diff', 'commit', 'detail', 'diff', 'commit']);
  for (let wait = 0; wait < 40 && !pane('.dock-scm-commit-diff').textContent.includes('second'); wait += 1)
    await settle();
  assert.match(pane('.dock-scm-commit-diff').textContent, /second/);
  assert.equal(notice(), false);
  assert.equal(mergeButton().disabled, false);

  answer = async () => detail({ title: 'The change, renamed' });
  diffAnswer = () => Promise.reject(new Error('no diff'));
  await refresh();
  assert.doesNotMatch(pane('h1').textContent, /renamed/);
  assert.match(pane('.dock-scm-commit-diff').textContent, /second/);
  assert.equal(notice(), true);
  assert.equal(mergeButton().disabled, true);

  // Two answers of GitHub's that stay apart end the reading.
  answer = async () => detail({ headRefOid: 'f'.repeat(40) });
  diffAnswer = async () => patchOf('third');
  asked.length = 0;
  await refresh();
  assert.deepEqual(asked, ['detail', 'diff', 'commit', 'detail', 'diff', 'commit']);
  assert.equal(notice(), true);
  assert.equal(mergeButton().disabled, true);
});

for (const [number, by, refusal] of [
  [
    9,
    'GitHub',
    'could not find pull request diff: HTTP 406: Sorry, the diff exceeded the maximum number of files (300). (https://api.github.com/repos/o/r/pulls/9)\nPullRequest.diff too_large',
  ],
  [10, 'the core', 'GitHub CLI output exceeded 4194304 bytes.'],
])
  test(`a diff ${by} refuses as too large is said to be, and the pull request stays open to review and merge`, async (t) => {
    overrideConfirmAction(() => true);
    t.after(() => overrideConfirmAction(null));
    const opened = { ...pullRequest, number };
    tabs = [opened, draft];
    answer = async () => detail();
    diffAnswer = () => Promise.reject(new Error(refusal));
    await openPullRequest(opened);
    assert.doesNotMatch(pane('.workspace-pr-editor-scroll').textContent, /Retry/);
    assert.equal(offered(), true);
    sent.length = 0;
    await press(mergeButton());
    await settle();
    assert.deepEqual(sent, [['merge', head]]);
    await openTab('Files changed');
    await press(pane('.dock-scm-commit-file-row'));
    assert.match(pane('.dock-scm-commit-diff').textContent, /too large/);
  });
