import assert from 'node:assert/strict';
import test from 'node:test';
import { buildIslandGitRequest, parseIslandGitRequestText, sendIslandGitRequest } from './island-git-request';

const rows = [
  { path: 'src/a.ts', status: 'M', additions: 3, deletions: 1 },
  { path: 'src/b.ts', status: 'A', additions: 10, deletions: 0 },
];
const status = {
  repository: true,
  branch: 'main',
  detached: false,
  upstream: true,
  upstreamName: 'origin/main',
  ahead: 2,
  behind: 0,
  remoteUrl: 'git@example.com:o/r.git',
};
const base = {
  source: 'session',
  rows,
  status,
  defaultBranch: 'main',
  gh: { installed: true, authenticated: true, login: 'me' },
};

test('the base ref is read for PRs and non-default branches only, using the resolved remote', async () => {
  const { islandGitBaseRef } = await import('./island-git-request');
  assert.equal(
    islandGitBaseRef('pr', { branch: 'main', detached: false, remoteName: 'upstream' }, 'main'),
    'upstream/main'
  );
  assert.equal(islandGitBaseRef('commit', { branch: 'main', detached: false, remoteName: 'upstream' }, 'main'), '');
  assert.equal(
    islandGitBaseRef('commit', { branch: 'f', detached: false, upstreamName: 'fork/f', remoteName: 'fork' }, 'main'),
    'fork/main'
  );
  assert.equal(
    islandGitBaseRef(
      'pr',
      { branch: 'f', detached: false, upstreamName: 'main', remoteName: 'origin', remote: true },
      'main'
    ),
    'origin/main'
  );
  assert.equal(
    islandGitBaseRef('pr', { branch: 'f', detached: false, upstreamName: 'main', remote: true }, 'main'),
    ''
  );
  assert.equal(
    islandGitBaseRef('pr', { branch: 'f', detached: false, upstreamName: 'release/v1', remote: true }, 'main'),
    ''
  );
  assert.equal(
    islandGitBaseRef('pr', { branch: 'f', detached: false, upstreamName: 'release/v1', remote: false }, 'main'),
    ''
  );
  assert.equal(islandGitBaseRef('pr', { branch: 'f', detached: false }, 'main'), '');
  assert.equal(islandGitBaseRef('pr', { branch: '', detached: true, remoteName: 'origin' }, 'main'), '');
});

test('the request goes through the session submit path with hidden content', async () => {
  const sent = [];
  const accepted = await sendIslandGitRequest({
    host: {
      gitStatus: async () => status,
      ghPrDefaultBranch: async () => 'main',
      githubCliStatus: async () => ({ installed: true, authenticated: false }),
      submitToSession: async (sessionId, content, options) => {
        sent.push({ sessionId, content, options });
        return true;
      },
    },
    sessionId: 's1',
    cwd: '/repo',
    action: 'commit',
    source: 'unstaged',
    rows,
  });
  assert.equal(accepted, true);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].sessionId, 's1');
  assert.match(sent[0].content, /installed, not authenticated/);
  assert.equal(parseIslandGitRequestText(sent[0].options.displayText).action, 'commit');
  assert.ok(sent[0].options.id);
  assert.notEqual(sent[0].options.displayText, sent[0].content);
});

test('a scope with unlisted untracked files says so and never claims to be complete', () => {
  const { content, meta } = buildIslandGitRequest({ ...base, action: 'commit', untrackedOmitted: 199_000 });
  assert.equal(meta, 'Current session · Files 199002');
  assert.match(content, /INCOMPLETE SCOPE: 199000 more untracked file\(s\) were not listed/);
  assert.match(content, /never claim the commits cover every change/);
  assert.doesNotMatch(content, /do not re-run git status/);
});
