import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { appendFile, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import {
  RELEASE_BOT_EMAIL,
  RELEASE_BOT_NAME,
  evaluateReleaseSync,
  parseBehindCommits,
  parseNameOnlyZ,
  parsePorcelainStatusZ,
  runReleaseSync,
} from './release-sync.mjs';

const BOT_COMMIT = {
  sha: '382057333e23bb93bc6747289e452ec3cc04cbca',
  authorName: RELEASE_BOT_NAME,
  authorEmail: RELEASE_BOT_EMAIL,
  subject: 'mixdog v1.5.3',
};

const HUMAN_COMMIT = {
  sha: '846ec83eddc7e8bcc388b5fdba8739dfd8ab143b',
  authorName: 'tempest1033',
  authorEmail: 'dev@tribgames.com',
  subject: 'fix(agent): something',
};

test('parsers handle NUL-delimited status (including renames), diff names, and log records', () => {
  assert.deepEqual(parsePorcelainStatusZ(' M src/app.mjs\0R  new/name.mjs\0old/name.mjs\0?? untracked.txt\0'), [
    'new/name.mjs',
    'old/name.mjs',
    'src/app.mjs',
    'untracked.txt',
  ]);
  assert.deepEqual(parseNameOnlyZ('package.json\0CHANGELOG.md\0'), ['CHANGELOG.md', 'package.json']);
  assert.deepEqual(
    parseBehindCommits(
      `${BOT_COMMIT.sha}\x1f${BOT_COMMIT.authorName}\x1f${BOT_COMMIT.authorEmail}\x1f${BOT_COMMIT.subject}\x1e\n`
    ),
    [BOT_COMMIT]
  );
});

test('evaluateReleaseSync fast-forwards only when strictly behind by release-bot commits with zero local file overlap', () => {
  const ok = evaluateReleaseSync({
    branch: 'main',
    upstream: 'origin/main',
    aheadCount: 0,
    behindCommits: [BOT_COMMIT],
    incomingFiles: ['package.json', 'CHANGELOG.md'],
    localModifiedFiles: ['src/unrelated.mjs'],
  });
  assert.equal(ok.action, 'fast_forward');

  // Human commit mixed with bot commit is refused.
  const human = evaluateReleaseSync({
    branch: 'main',
    upstream: 'origin/main',
    aheadCount: 0,
    behindCommits: [BOT_COMMIT, HUMAN_COMMIT],
    incomingFiles: ['package.json'],
    localModifiedFiles: [],
  });
  assert.equal(human.action, 'refuse');
  assert.equal(human.reason, 'non_bot_commits');
  assert.match(human.message, /tempest1033/);

  // Same display name with wrong email is refused.
  const spoofed = evaluateReleaseSync({
    branch: 'main',
    upstream: 'origin/main',
    aheadCount: 0,
    behindCommits: [{ ...BOT_COMMIT, authorEmail: 'someone@example.com' }],
    incomingFiles: ['package.json'],
    localModifiedFiles: [],
  });
  assert.equal(spoofed.action, 'refuse');
  assert.equal(spoofed.reason, 'non_bot_commits');

  // Overlapping local modification is refused.
  const overlap = evaluateReleaseSync({
    branch: 'main',
    upstream: 'origin/main',
    aheadCount: 0,
    behindCommits: [BOT_COMMIT],
    incomingFiles: ['package.json', 'CHANGELOG.md'],
    localModifiedFiles: ['src/unrelated.mjs', 'package.json'],
  });
  assert.equal(overlap.action, 'refuse');
  assert.equal(overlap.reason, 'local_modifications_overlap');
  assert.deepEqual(overlap.overlappingFiles, ['package.json']);

  // Diverged, detached, no upstream, operation in progress are refused.
  assert.equal(
    evaluateReleaseSync({ branch: 'main', upstream: 'origin/main', aheadCount: 1, behindCommits: [BOT_COMMIT] }).reason,
    'diverged'
  );
  assert.equal(evaluateReleaseSync({ branch: null, upstream: null }).reason, 'detached_head');
  assert.equal(evaluateReleaseSync({ branch: 'feature', upstream: null }).reason, 'no_upstream');
  assert.equal(
    evaluateReleaseSync({ branch: 'main', upstream: 'origin/main', inProgressOperation: 'rebase' }).reason,
    'operation_in_progress'
  );

  // Already up to date or strictly ahead is a no-op.
  assert.equal(evaluateReleaseSync({ branch: 'main', upstream: 'origin/main' }).action, 'noop');
  assert.equal(evaluateReleaseSync({ branch: 'main', upstream: 'origin/main', aheadCount: 2 }).action, 'noop');
});

function git(cwd, ...args) {
  return execFileSync('git', ['-c', 'core.autocrlf=false', ...args], {
    cwd,
    encoding: 'utf8',
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
  }).trim();
}

test('runReleaseSync real git flow: dry-run, overlap refusal, fast-forward with unrelated edits, and non-bot refusal', async (t) => {
  const local = await mkdtemp(join(tmpdir(), 'mixdog-release-sync-test-'));
  t.after(() => rm(local, { recursive: true, force: true }));

  git(local, 'init', '--quiet', '--initial-branch=main');
  await appendFile(
    join(local, '.git', 'config'),
    '[core]\n\tautocrlf = false\n[branch "main"]\n\tremote = .\n\tmerge = refs/heads/upstream-main\n'
  );
  await writeFile(join(local, 'package.json'), '{"version":"1.5.2"}\n');
  await writeFile(join(local, 'local-work.txt'), 'original\n');
  await writeFile(join(local, 'staged-work.txt'), 'staged-original\n');
  git(local, 'add', '.');
  git(local, '-c', 'user.name=Dev User', '-c', 'user.email=dev@example.com', 'commit', '-q', '-m', 'initial');
  const beforeSha = git(local, 'rev-parse', 'HEAD');

  // Create a local upstream branch holding a release-bot commit (avoids clone/push overhead).
  git(local, 'checkout', '-q', '-b', 'upstream-main');
  await writeFile(join(local, 'package.json'), '{"version":"1.5.3"}\n');
  git(local, 'add', 'package.json');
  git(
    local,
    '-c',
    `user.name=${RELEASE_BOT_NAME}`,
    '-c',
    `user.email=${RELEASE_BOT_EMAIL}`,
    'commit',
    '-q',
    '-m',
    'mixdog v1.5.3'
  );
  const botSha = git(local, 'rev-parse', 'HEAD');

  git(local, 'checkout', '-q', 'main');

  // Unrelated local edits (both unstaged and staged) + overlapping edit to package.json.
  await writeFile(join(local, 'local-work.txt'), 'in-progress edit\n');
  await writeFile(join(local, 'staged-work.txt'), 'staged edit\n');
  git(local, 'add', 'staged-work.txt');
  await writeFile(join(local, 'package.json'), '{"version":"1.5.2","local":true}\n');

  const blockedOverlap = runReleaseSync({ cwd: local, fetch: false, log: () => {} });
  assert.equal(blockedOverlap.action, 'refuse');
  assert.equal(blockedOverlap.reason, 'local_modifications_overlap');
  assert.equal(git(local, 'rev-parse', 'HEAD'), beforeSha);

  // Restore overlapping file; dry-run reports fast_forward without moving HEAD.
  await writeFile(join(local, 'package.json'), '{"version":"1.5.2"}\n');
  const dry = runReleaseSync({ cwd: local, dryRun: true, fetch: false, log: () => {} });
  assert.equal(dry.action, 'fast_forward');
  assert.equal(dry.fastForwarded, false);
  assert.equal(git(local, 'rev-parse', 'HEAD'), beforeSha);

  // Real sync fast-forwards to bot commit while preserving unrelated unstaged + staged edits.
  const synced = runReleaseSync({ cwd: local, dryRun: false, fetch: false, log: () => {} });
  assert.equal(synced.action, 'fast_forward');
  assert.equal(synced.fastForwarded, true);
  assert.equal(synced.targetSha, botSha);
  assert.equal(git(local, 'rev-parse', 'HEAD'), botSha);
  assert.equal(await readFile(join(local, 'package.json'), 'utf8'), '{"version":"1.5.3"}\n');
  assert.equal(await readFile(join(local, 'local-work.txt'), 'utf8'), 'in-progress edit\n');
  assert.equal(await readFile(join(local, 'staged-work.txt'), 'utf8'), 'staged edit\n');
  assert.equal(git(local, 'diff', '--cached', '--name-only'), 'staged-work.txt');

  // Advance upstream-main with a human commit via plumbing (leaving working tree untouched) -> refused.
  const tree = git(local, 'rev-parse', `${botSha}^{tree}`);
  const humanSha = git(
    local,
    '-c',
    'user.name=Dev User',
    '-c',
    'user.email=dev@example.com',
    'commit-tree',
    tree,
    '-p',
    botSha,
    '-m',
    'feat: human work'
  );
  git(local, 'update-ref', 'refs/heads/upstream-main', humanSha);

  const blockedHuman = runReleaseSync({ cwd: local, fetch: false, log: () => {} });
  assert.equal(blockedHuman.action, 'refuse');
  assert.equal(blockedHuman.reason, 'non_bot_commits');
  assert.equal(git(local, 'rev-parse', 'HEAD'), botSha);
});

test('runReleaseSync inspects and fast-forwards the exact checked SHA rather than the mutable upstream ref', () => {
  const calls = [];
  const gitRunner = (args) => {
    calls.push(args);
    if (args[0] === 'symbolic-ref') return 'main\n';
    if (args[0] === 'rev-parse' && args[1] === '--abbrev-ref') return 'origin/main\n';
    if (args[0] === 'rev-parse' && args[2] === '--git-dir') return '/fake/.git\n';
    if (args[0] === 'rev-parse' && args[1] === '--verify') return `${BOT_COMMIT.sha}\n`;
    if (args[0] === 'rev-list') return '0\n';
    if (args[0] === 'log') {
      return `${BOT_COMMIT.sha}\x1f${BOT_COMMIT.authorName}\x1f${BOT_COMMIT.authorEmail}\x1f${BOT_COMMIT.subject}\x1e\n`;
    }
    if (args[0] === 'diff') return 'package.json\0';
    if (args[0] === 'status') return '';
    if (args[0] === 'merge') return '';
    throw new Error(`unexpected git args: ${args.join(' ')}`);
  };

  const result = runReleaseSync({ cwd: '/fake', fetch: false, gitRunner, log: () => {} });
  assert.equal(result.action, 'fast_forward');
  assert.equal(result.fastForwarded, true);
  assert.equal(result.targetSha, BOT_COMMIT.sha);
  assert.deepEqual(
    calls.find((args) => args[0] === 'rev-list'),
    ['rev-list', '--count', `${BOT_COMMIT.sha}..HEAD`]
  );
  assert.deepEqual(
    calls.find((args) => args[0] === 'log'),
    ['log', '--format=%H%x1f%an%x1f%ae%x1f%s%x1e', `HEAD..${BOT_COMMIT.sha}`]
  );
  assert.deepEqual(
    calls.find((args) => args[0] === 'diff'),
    ['diff', '--name-only', '-z', `HEAD..${BOT_COMMIT.sha}`]
  );
  assert.deepEqual(
    calls.find((args) => args[0] === 'merge'),
    ['merge', '--ff-only', BOT_COMMIT.sha]
  );
});
