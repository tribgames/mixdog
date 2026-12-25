import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const noop = () => {};

function commitEntry(overrides = {}) {
  return {
    hash: '1111111111111111111111111111111111111111',
    shortHash: '1111111',
    subject: 'Commit subject',
    when: '1 minute ago',
    author: 'Tester',
    authoredAt: '2026-01-02T03:04:05+00:00',
    isHead: false,
    pushed: false,
    parents: [],
    refs: [],
    tags: [],
    branches: [],
    remotes: [],
    ...overrides,
  };
}

function menuFor(entry) {
  return buildSourceControlCommitMenu({
    actions: {
      amend: noop,
      checkout: noop,
      cherryPick: noop,
      copySha: noop,
      copyTags: noop,
      createBranch: noop,
      createTag: noop,
      deleteTag: noop,
      openHostedCommit: noop,
      reset: noop,
      revert: noop,
      undo: noop,
    },
    capabilities: {
      amend: true,
      checkout: true,
      cherryPick: true,
      createBranch: true,
      createTag: true,
      deleteTag: true,
      openExternal: true,
      reset: true,
      revert: true,
      undo: true,
    },
    commitUrl: '',
    conflictCount: 0,
    entry,
    historyBusyReason: '',
    missingChannel: (action) => action,
    statusUnborn: false,
  });
}

const { buildSourceControlCommitMenu } = await import('./source-control-history-menu');
const { commitWebUrl, historyCommitActions } = await import('./source-control-actions');
const { sourceControlRemoteActions } = await import('./source-control-remote-actions');
const { gitRemoteWebUrl, pullRequestUrl } = await import('./source-control-support');
const { overrideConfirmAction } = await import('./app-confirm');

test('amend and undo are offered only on the HEAD commit, regardless of row position', () => {
  const fetchedRemoteFirstRow = commitEntry({
    hash: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
    shortHash: 'aaaaaaa',
    subject: 'Newer commit on origin/main',
    isHead: false,
    pushed: false,
    remotes: ['origin/main'],
  });
  const headSecondRow = commitEntry({
    hash: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
    shortHash: 'bbbbbbb',
    subject: 'Local HEAD commit',
    isHead: true,
    pushed: false,
    branches: ['main'],
  });

  const remoteMenu = menuFor(fetchedRemoteFirstRow);
  const remoteAmend = remoteMenu.find((item) => item.id === 'amend');
  const remoteUndo = remoteMenu.find((item) => item.id === 'undo');
  assert.equal(remoteAmend.disabled, true);
  assert.equal(remoteUndo.disabled, true);
  assert.equal(remoteAmend.title, 'Only the current HEAD commit can be amended');
  assert.equal(remoteUndo.title, 'Only the current HEAD commit can be undone');

  const headMenu = menuFor(headSecondRow);
  assert.equal(headMenu.find((item) => item.id === 'amend').disabled, false);
  assert.equal(headMenu.find((item) => item.id === 'undo').disabled, false);
});

test('amendCommitAt and undoCommitAt refuse non-HEAD entries, name HEAD, and forward checked paths and expectedHead', async (t) => {
  installTestDom(t, { html: '<!doctype html><body></body>', expose: ['HTMLElement', 'Node', 'Event'] });
  const prompts = [];
  const amendCalls = [];
  const undoCalls = [];
  const preparedAllowEmpty = [];
  let cleared = 0;

  overrideConfirmAction((message) => {
    prompts.push(message);
    return true;
  });
  t.after(() => overrideConfirmAction(null));

  const api = {
    gitAmend: async (cwd, message, paths, expectedHead) => {
      amendCalls.push({ cwd, message, paths, expectedHead });
      return '[main bbbbbbb] amended';
    },
    gitUndoLastCommit: async (cwd, expectedHead) => {
      undoCalls.push({ cwd, expectedHead });
      return '';
    },
  };
  const run = async (_key, task) => await task();

  const actions = historyCommitActions(
    { api, projectPath: '/repo', run, setError: noop },
    {
      commitMessage: '',
      clearCommitDraft: () => {
        cleared += 1;
      },
      prepareAmendPaths: async (allowEmpty) => {
        preparedAllowEmpty.push(allowEmpty);
        return ['checked-unstaged.ts'];
      },
    }
  );

  const remoteEntry = commitEntry({
    hash: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
    shortHash: 'aaaaaaa',
    subject: 'Remote tip',
    isHead: false,
  });
  const headEntry = commitEntry({
    hash: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
    shortHash: 'bbbbbbb',
    subject: 'Local HEAD',
    isHead: true,
  });

  actions.amendCommitAt(remoteEntry);
  actions.undoCommitAt(remoteEntry);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(prompts, []);
  assert.deepEqual(amendCalls, []);
  assert.deepEqual(undoCalls, []);

  actions.amendCommitAt(headEntry);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(prompts.length, 1);
  assert.match(prompts[0], /bbbbbbb\s+Local HEAD/);
  assert.deepEqual(preparedAllowEmpty, [false]);
  assert.deepEqual(amendCalls, [
    {
      cwd: '/repo',
      message: undefined,
      paths: ['checked-unstaged.ts'],
      expectedHead: headEntry.hash,
    },
  ]);
  assert.equal(cleared, 1);

  actions.undoCommitAt(headEntry);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(prompts.length, 2);
  assert.match(prompts[1], /bbbbbbb\s+Local HEAD/);
  assert.deepEqual(undoCalls, [{ cwd: '/repo', expectedHead: headEntry.hash }]);
});

test('sourceControlRemoteActions omits unknown remote names instead of inventing origin or a local branch', () => {
  const ambiguous = sourceControlRemoteActions({
    status: {
      repository: true,
      branch: 'topic',
      detached: false,
      unborn: false,
      upstream: true,
      upstreamName: 'release/v1',
      remote: true,
      ahead: 0,
      behind: 0,
      operation: '',
      files: [],
    },
    busy: '',
    canFetch: true,
    canPush: true,
    missingChannel: (label) => label,
    onFetch: noop,
    onPush: noop,
  });
  assert.equal(ambiguous.remoteName, '');
  assert.equal(ambiguous.fetchEntry.target, '');
  assert.equal(ambiguous.fetchEntry.label, 'Fetch');
  assert.equal(ambiguous.pushEntry.target, '');
  assert.equal(ambiguous.pushEntry.label, 'Push');

  const singleRemote = sourceControlRemoteActions({
    status: {
      repository: true,
      branch: 'topic',
      detached: false,
      unborn: false,
      upstream: true,
      upstreamName: 'main',
      remote: true,
      remoteName: 'upstream',
      ahead: 0,
      behind: 0,
      operation: '',
      files: [],
    },
    busy: '',
    canFetch: true,
    canPush: true,
    missingChannel: (label) => label,
    onFetch: noop,
    onPush: noop,
  });
  assert.equal(singleRemote.remoteName, 'upstream');
  assert.equal(singleRemote.fetchEntry.target, 'upstream');
  assert.equal(singleRemote.fetchEntry.label, 'Fetch upstream');
  assert.equal(singleRemote.pushEntry.target, 'upstream');
  assert.equal(singleRemote.pushEntry.label, 'Push upstream');
});

test('gitRemoteWebUrl derives HTTPS URLs for ssh:// remotes with optional user and port', () => {
  assert.equal(gitRemoteWebUrl('ssh://git@github.com/owner/repo.git'), 'https://github.com/owner/repo');
  assert.equal(gitRemoteWebUrl('ssh://git@github.com:22/owner/repo.git'), 'https://github.com/owner/repo');
  assert.equal(
    gitRemoteWebUrl('ssh://git@gitlab.example.com:2222/group/sub/repo.git'),
    'https://gitlab.example.com/group/sub/repo'
  );
  assert.equal(gitRemoteWebUrl('ssh://github.com/owner/repo'), 'https://github.com/owner/repo');
  assert.equal(gitRemoteWebUrl('git@github.com:owner/repo.git'), 'https://github.com/owner/repo');
  assert.equal(gitRemoteWebUrl('https://github.com/owner/repo.git'), 'https://github.com/owner/repo');
  assert.equal(gitRemoteWebUrl('file:///tmp/repo.git'), '');

  assert.equal(
    pullRequestUrl('ssh://git@github.com:22/owner/repo.git', 'feat/ssh-url'),
    'https://github.com/owner/repo/compare/feat/ssh-url?expand=1'
  );
  assert.equal(
    commitWebUrl('ssh://git@github.com:22/owner/repo.git', 'abcdef1234'),
    'https://github.com/owner/repo/commit/abcdef1234'
  );
});

test('a commit says when it was made in the language of the app; an entry without its date keeps what git said', async (t) => {
  const { act, createElement, createRef } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { default: i18n } = await import('./i18n');
  const { HistoryList } = await import('./source-control-history-list');
  const { default: ko } = await import('./locales/ko.json', { with: { type: 'json' } });
  const { window, restore } = installTestDom();
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  i18n.addResourceBundle('ko', 'translation', ko);
  await i18n.changeLanguage('ko');
  const host = window.document.body.appendChild(window.document.createElement('div'));
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    await i18n.changeLanguage('en');
    restore();
  });
  const entries = [
    commitEntry({ hash: 'a', when: '3 minutes ago', authoredAt: new Date(Date.now() - 180_500).toISOString() }),
    commitEntry({ hash: 'b', when: '4 minutes ago', authoredAt: '' }),
    commitEntry({ hash: 'c', when: '3 years ago', authoredAt: new Date(2021, 9, 9, 12).toISOString() }),
  ];
  const rowProps = () => ({
    remoteName: 'origin',
    pushBlocked: false,
    pushReason: '',
    onOpen: noop,
    onOpenMenu: noop,
    onPush: noop,
  });
  await act(async () =>
    root.render(
      createElement(HistoryList, {
        scrollRef: createRef(),
        rowWindow: { leading: 0, trailing: 0 },
        entries,
        total: entries.length,
        loading: false,
        rowProps,
      })
    )
  );
  const rows = [...host.querySelectorAll('.dock-scm-commit-row')];
  assert.match(rows.pop().querySelector('small').textContent, /^Tester · 2021년 10월 9일/);
  assert.deepEqual(
    rows.map((row) => row.querySelector('small').textContent),
    ['Tester · 3분 전', 'Tester · 4 minutes ago']
  );
  assert.match(rows[0].getAttribute('aria-label'), /Tester, 3분 전/);
});
