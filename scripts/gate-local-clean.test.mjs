import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, rmSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';

import { LOCALES } from './check-changelog-locales.mjs';
import {
  checkCiFullGatePassed,
  checkCommitFastPreChecks,
  decideGateSkip,
  decideNativeDllCopy,
  defaultTsxCacheDir,
  defaultWorktreePath,
  INSTALL_DIRS,
  isGateNoOpPath,
  isProcessAlive,
  NATIVE_DLL_REL,
  parseArgs,
  parseGateWorktreeName,
  pruneStaleGateWorktrees,
  resolveMainCheckoutRoot,
  runCleanLocalGate,
  runParallelInstalls,
} from './gate-local-clean.mjs';
import { findGatePass, gatePassFilePath, readGatePasses, recordGatePass } from './lib/gate-pass-record.mjs';

const SHA_A = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const SHA_B = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';
const SHA_C = 'cccccccccccccccccccccccccccccccccccccccc';

test('gate-pass-record writes, reads, prunes, and ignores malformed files', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-pass-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const passFile = gatePassFilePath(dir);

  assert.equal(findGatePass(passFile, SHA_A), null);
  assert.equal(
    recordGatePass(passFile, SHA_A, { passedAt: '2026-12-07T01:00:00.000Z', durationMs: 10_200, maxEntries: 2 }),
    null
  );
  assert.equal(
    recordGatePass(passFile, SHA_B, { passedAt: '2026-12-07T02:00:00.000Z', durationMs: 9_500, maxEntries: 2 }),
    null
  );
  assert.deepEqual(findGatePass(passFile, SHA_A), { passedAt: '2026-12-07T01:00:00.000Z', durationMs: 10_200 });

  const shaC = 'cccccccccccccccccccccccccccccccccccccccc';
  assert.equal(
    recordGatePass(passFile, shaC, { passedAt: '2026-12-07T03:00:00.000Z', durationMs: 8_000, maxEntries: 2 }),
    null
  );
  assert.deepEqual(Object.keys(readGatePasses(passFile)).sort(), [SHA_B, shaC]);

  await writeFile(passFile, '{not-json');
  assert.deepEqual(readGatePasses(passFile), {});
});

test('decideNativeDllCopy copies only on Windows when DLL exists and is at least as new as native commits', () => {
  const commitSec = 1_796_500_000;
  assert.equal(
    decideNativeDllCopy({
      platform: 'win32',
      dllExists: true,
      dllMtimeMs: commitSec * 1000,
      latestNativeCommitTimeSec: commitSec,
    }).copy,
    true
  );
  assert.equal(
    decideNativeDllCopy({
      platform: 'win32',
      dllExists: true,
      dllMtimeMs: (commitSec + 60) * 1000,
      latestNativeCommitTimeSec: commitSec,
    }).copy,
    true
  );
  const stale = decideNativeDllCopy({
    platform: 'win32',
    dllExists: true,
    dllMtimeMs: (commitSec - 1) * 1000,
    latestNativeCommitTimeSec: commitSec,
  });
  assert.equal(stale.copy, false);
  assert.match(stale.reason, /newer than/);

  const missing = decideNativeDllCopy({
    platform: 'win32',
    dllExists: false,
    dllMtimeMs: 0,
    latestNativeCommitTimeSec: commitSec,
  });
  assert.equal(missing.copy, false);
  assert.match(missing.reason, /not found/);

  assert.equal(
    decideNativeDllCopy({
      platform: 'linux',
      dllExists: true,
      dllMtimeMs: (commitSec + 60) * 1000,
      latestNativeCommitTimeSec: commitSec,
    }).copy,
    false
  );
});

test('defaultWorktreePath places the worktree beside the repo root, not under tmpdir', () => {
  const repoRoot = resolve('C:/work/repo');
  const wt = defaultWorktreePath({ repoRoot, commitSha: SHA_A, pid: 4242, suffix: 'abc123' });
  assert.equal(dirname(wt), dirname(repoRoot));
  assert.ok(wt.endsWith('.mixdog-gate-worktree-aaaaaaa-4242-abc123'));
  assert.equal(resolveMainCheckoutRoot(join(repoRoot, '.git'), repoRoot), repoRoot);
  assert.deepEqual(parseArgs(['origin/main', '--test-concurrency=4', '--dry-run']), {
    commit: 'origin/main',
    worktreeDir: null,
    testConcurrency: '4',
    dryRun: true,
    force: false,
  });
  assert.deepEqual(parseArgs(['--force']), {
    commit: 'HEAD',
    worktreeDir: null,
    testConcurrency: null,
    dryRun: false,
    force: true,
  });
});

test('runParallelInstalls starts all three npm ci installs concurrently', async () => {
  const started = [];
  let releaseAll;
  const barrier = new Promise((resolvePromise) => {
    releaseAll = resolvePromise;
  });

  const results = await runParallelInstalls('/fake/wt', {
    installDirs: INSTALL_DIRS,
    log: () => {},
    runInstall: async (dir) => {
      started.push(dir);
      if (started.length === INSTALL_DIRS.length) releaseAll();
      await barrier;
      return { dir, code: 0, output: '' };
    },
  });

  assert.deepEqual(started, [...INSTALL_DIRS]);
  assert.equal(results.length, 3);
});

test('runCleanLocalGate orchestrates setup, parallel installs, DLL copy, gate, pass recording, and teardown', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-clean-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const gitCommonDir = join(dir, 'repo', '.git');
  const repoRoot = join(dir, 'repo');
  await mkdir(gitCommonDir, { recursive: true });

  const events = [];
  const gitRunner = (args) => {
    events.push(['git', ...args]);
    if (args[0] === 'rev-parse') return `${SHA_A}\n`;
    if (args[0] === 'log') return '1796500000\n';
    if (args[0] === 'worktree') return '';
    throw new Error(`unexpected git: ${args.join(' ')}`);
  };

  // Dry run touches nothing.
  const dry = await runCleanLocalGate({
    commit: 'HEAD',
    dryRun: true,
    repoRoot,
    platform: 'win32',
    gitCommonDir,
    gitRunner,
    statFile: () => ({ mtimeMs: 1_796_500_500_000 }),
    log: () => {},
  });
  assert.equal(dry.dryRun, true);
  assert.equal(dry.dllDecision.copy, true);
  assert.ok(!events.some((e) => e[1] === 'worktree'));

  // Full pass records the commit and tears down the worktree.
  events.length = 0;
  const copied = [];
  const cleaned = [];
  let seenGateEnv = null;
  const passResult = await runCleanLocalGate({
    commit: 'HEAD',
    worktreeDir: join(dir, 'wt-pass'),
    testConcurrency: '4',
    repoRoot,
    platform: 'win32',
    gitCommonDir,
    gitRunner,
    env: {},
    statFile: () => ({ mtimeMs: 1_796_500_500_000 }),
    copyFile: (src, dest) => copied.push({ src, dest }),
    runInstall: async (installDir) => {
      events.push(['install', installDir]);
      return { dir: installDir, code: 0, output: '' };
    },
    runGate: async ({ worktreePath, gateArgs, env }) => {
      seenGateEnv = env;
      events.push(['gate', worktreePath, ...gateArgs]);
      return { code: 0, output: '' };
    },
    cleanup: ({ worktreePath }) => cleaned.push(worktreePath),
    log: () => {},
  });

  assert.equal(passResult.ok, true);
  assert.equal(copied.length, 1);
  assert.ok(copied[0].dest.endsWith(NATIVE_DLL_REL));
  assert.equal(cleaned.length, 1);
  assert.equal(seenGateEnv.MIXDOG_TEST_TSX_CACHE_DIR, defaultTsxCacheDir(repoRoot));
  assert.ok(!seenGateEnv.MIXDOG_TEST_TSX_CACHE_DIR.startsWith(join(dir, 'wt-pass')));
  assert.ok(events.some((e) => e[0] === 'gate' && e.includes('--test-concurrency=4')));
  assert.ok(findGatePass(gatePassFilePath(gitCommonDir), SHA_A));

  // Failed gate does not record a pass, yet still cleans up the worktree.
  cleaned.length = 0;
  const failResult = await runCleanLocalGate({
    commit: 'HEAD',
    worktreeDir: join(dir, 'wt-fail'),
    repoRoot,
    platform: 'win32',
    gitCommonDir,
    gitRunner: (args) => {
      if (args[0] === 'rev-parse') return `${SHA_B}\n`;
      if (args[0] === 'log') return '1796500000\n';
      return '';
    },
    statFile: () => ({ mtimeMs: 1_796_400_000_000 }), // stale DLL -> skipped
    copyFile: () => {
      throw new Error('stale DLL must not be copied');
    },
    runInstall: async (installDir) => ({ dir: installDir, code: 0, output: '' }),
    runGate: async () => ({ code: 1, output: 'failed' }),
    cleanup: ({ worktreePath }) => cleaned.push(worktreePath),
    log: () => {},
  });
  assert.equal(failResult.ok, false);
  assert.equal(failResult.dllDecision.copy, false);
  assert.equal(cleaned.length, 1);
  assert.equal(findGatePass(gatePassFilePath(gitCommonDir), SHA_B), null);
});

test('runCleanLocalGate stops child process trees and waits for their exit before removing the worktree on abort', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-clean-abort-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const gitCommonDir = join(dir, 'repo', '.git');
  const repoRoot = join(dir, 'repo');
  const worktreeDir = join(dir, 'wt-abort');
  const readyFile = join(dir, 'grandchild-ready');
  await mkdir(gitCommonDir, { recursive: true });
  await mkdir(worktreeDir, { recursive: true });

  // Child spawns a grandchild holding an open file handle inside worktreeDir;
  // on Windows, worktreeDir cannot be deleted while the grandchild is still alive.
  const childScript = join(dir, 'hold-tree.mjs');
  const grandchildScript = join(dir, 'hold-lock.mjs');
  await writeFile(
    grandchildScript,
    [
      "import { openSync, writeFileSync } from 'node:fs';",
      "import { join } from 'node:path';",
      'const [wt, ready] = process.argv.slice(2);',
      "openSync(join(wt, 'held.lock'), 'w');",
      'writeFileSync(ready, String(process.pid));',
      'setInterval(() => {}, 60_000);',
    ].join('\n')
  );
  await writeFile(
    childScript,
    [
      "import { spawn } from 'node:child_process';",
      'const [grandchildPath, wt, ready] = process.argv.slice(2);',
      'const grandchild = spawn(process.execPath, [grandchildPath, wt, ready], { stdio: "ignore", windowsHide: true });',
      'setInterval(() => { if (grandchild.exitCode !== null) process.exit(0); }, 50);',
    ].join('\n')
  );

  const controller = new AbortController();
  const order = [];
  let copyCalled = false;
  let gateCalled = false;
  let grandchildPid = null;

  const waitForReady = new Promise((resolvePromise, reject) => {
    const deadline = Date.now() + 5_000;
    const poll = setInterval(async () => {
      if (existsSync(readyFile)) {
        clearInterval(poll);
        grandchildPid = Number((await readFile(readyFile, 'utf8')).trim());
        resolvePromise();
      } else if (Date.now() > deadline) {
        clearInterval(poll);
        reject(new Error('grandchild never wrote ready file'));
      }
    }, 25);
  });

  const runPromise = runCleanLocalGate({
    commit: 'HEAD',
    worktreeDir,
    repoRoot,
    gitCommonDir,
    abortSignal: controller.signal,
    gitRunner: (args) => {
      if (args[0] === 'rev-parse') return `${SHA_A}\n`;
      if (args[0] === 'log') return '1796500000\n';
      return '';
    },
    statFile: () => ({ mtimeMs: 1_796_500_500_000 }),
    copyFile: () => {
      copyCalled = true;
    },
    runInstall: async (installDir, { spawnTracked }) => {
      if (installDir !== '.') return { dir: installDir, code: 0, output: '' };
      const res = await spawnTracked(process.execPath, [childScript, grandchildScript, worktreeDir, readyFile], {
        cwd: worktreeDir,
        stdio: ['ignore', 'pipe', 'pipe'],
      });
      order.push('child-exited');
      return { dir: installDir, ...res };
    },
    runGate: async () => {
      gateCalled = true;
      return { code: 0, output: '' };
    },
    cleanup: ({ worktreePath }) => {
      order.push('cleanup');
      // Synchronous delete without retries: fails with EBUSY on Windows if grandchild still holds held.lock.
      rmSync(worktreePath, { recursive: true, force: false });
    },
    log: () => {},
  });

  await waitForReady;
  assert.ok(Number.isInteger(grandchildPid) && grandchildPid > 0);
  controller.abort();

  // runParallelInstalls throws because the killed child exited non-zero; swallow the expected abort error.
  await runPromise.catch(() => {});

  assert.equal(copyCalled, false, 'DLL copy must not run after abort');
  assert.equal(gateCalled, false, 'gate-local must not run after abort');
  assert.equal(findGatePass(gatePassFilePath(gitCommonDir), SHA_A), null, 'aborted run must not record a pass');
  assert.equal(existsSync(worktreeDir), false, 'worktree directory must be removed cleanly after child tree exit');
  assert.equal(order.indexOf('child-exited') >= 0, true, `expected child-exited in ${JSON.stringify(order)}`);
  assert.equal(order.indexOf('cleanup') >= 0, true, `expected cleanup in ${JSON.stringify(order)}`);
  assert.ok(
    order.indexOf('child-exited') < order.indexOf('cleanup'),
    `children must exit before cleanup runs (got ${JSON.stringify(order)})`
  );
  // Confirm grandchild process is gone too.
  assert.throws(() => process.kill(grandchildPid, 0), /ESRCH|EPERM/);
});

test('gate-local-clean skips already-passed commits and allows --force to rerun', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-skip-exact-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const repoRoot = join(dir, 'repo');
  const gitCommonDir = join(repoRoot, '.git');
  await mkdir(gitCommonDir, { recursive: true });
  const passFile = gatePassFilePath(gitCommonDir);
  recordGatePass(passFile, SHA_A, { passedAt: '2026-12-10T00:00:00.000Z', durationMs: 5_000 });

  let worktreeCreated = false;
  let installCalled = false;
  let gateCalled = false;
  const gitRunner = (args) => {
    if (args[0] === 'rev-parse') return `${SHA_A}\n`;
    if (args[0] === 'log') return '1796500000\n';
    if (args[0] === 'worktree' && args[1] === 'add') {
      worktreeCreated = true;
      return '';
    }
    if (args[0] === 'worktree') return '';
    throw new Error(`unexpected git: ${args.join(' ')}`);
  };

  const dry = await runCleanLocalGate({
    commit: 'HEAD',
    dryRun: true,
    repoRoot,
    gitCommonDir,
    gitRunner,
    checkCiPass: () => null,
    log: () => {},
  });
  assert.equal(dry.skipDecision.skip, true);
  assert.equal(dry.skipDecision.reason, 'already_passed_local');

  const skipped = await runCleanLocalGate({
    commit: 'HEAD',
    repoRoot,
    gitCommonDir,
    gitRunner,
    checkCiPass: () => null,
    runInstall: async () => {
      installCalled = true;
      return { dir: '.', code: 0, output: '' };
    },
    runGate: async () => {
      gateCalled = true;
      return { code: 0, output: '' };
    },
    log: () => {},
  });
  assert.equal(skipped.ok, true);
  assert.equal(skipped.skipped, true);
  assert.equal(skipped.skipReason, 'already_passed_local');
  assert.equal(worktreeCreated, false);
  assert.equal(installCalled, false);
  assert.equal(gateCalled, false);

  // Exact commit already passed CI Release Gate also skips and does not write a fake local pass.
  const ciSkipped = await runCleanLocalGate({
    commit: 'HEAD',
    repoRoot,
    gitCommonDir,
    gitRunner: (args) => {
      if (args[0] === 'rev-parse') return `${SHA_B}\n`;
      if (args[0] === 'log') return '1796500000\n';
      if (args[0] === 'worktree' && args[1] === 'add') {
        worktreeCreated = true;
        return '';
      }
      return '';
    },
    checkCiPass: (sha) => (sha === SHA_B ? { source: 'ci', runId: 999, htmlUrl: 'https://example.test/999' } : null),
    runInstall: async () => {
      installCalled = true;
      return { dir: '.', code: 0, output: '' };
    },
    runGate: async () => {
      gateCalled = true;
      return { code: 0, output: '' };
    },
    log: () => {},
  });
  assert.equal(ciSkipped.ok, true);
  assert.equal(ciSkipped.skipped, true);
  assert.equal(ciSkipped.skipReason, 'already_passed_ci');
  assert.equal(worktreeCreated, false);
  assert.equal(findGatePass(passFile, SHA_B), null);

  // --force bypasses the recorded pass and runs the clean worktree gate.
  const forced = await runCleanLocalGate({
    commit: 'HEAD',
    force: true,
    worktreeDir: join(dir, 'wt-force'),
    repoRoot,
    gitCommonDir,
    gitRunner,
    checkCiPass: () => null,
    runInstall: async (installDir) => {
      installCalled = true;
      return { dir: installDir, code: 0, output: '' };
    },
    runGate: async () => {
      gateCalled = true;
      return { code: 0, output: '' };
    },
    cleanup: () => {},
    log: () => {},
  });
  assert.equal(forced.ok, true);
  assert.equal(forced.skipped, undefined);
  assert.equal(worktreeCreated, true);
  assert.equal(installCalled, true);
  assert.equal(gateCalled, true);
});

test('gate-local-clean skips full suite for docs/changelog-only commits over a passed ancestor and enforces fast pre-checks', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-docs-only-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const repoRoot = join(dir, 'repo');
  const gitCommonDir = join(repoRoot, '.git');
  await mkdir(gitCommonDir, { recursive: true });
  const passFile = gatePassFilePath(gitCommonDir);

  assert.equal(isGateNoOpPath('CHANGELOG.md'), true);
  assert.equal(isGateNoOpPath('changelog/ko.md'), true);
  assert.equal(isGateNoOpPath('docs/testing.md'), true);
  assert.equal(isGateNoOpPath('docs/nested/guide.md'), true);
  assert.equal(isGateNoOpPath('src/index.mjs'), false);
  assert.equal(isGateNoOpPath('package.json'), false);
  assert.equal(isGateNoOpPath('README.md'), false);

  const englishChangelog = [
    '# Changelog',
    '',
    'All notable changes.',
    '',
    '## Unreleased',
    '',
    '- Added a new feature.',
    '',
    '## v1.5.4 - 2026-12-09',
    '',
    '- Fixed a bug.',
    '',
  ].join('\n');
  const translatedChangelog = (lang) =>
    [
      `# Changelog (${lang})`,
      '',
      `Translated intro for ${lang}.`,
      '',
      '## Unreleased',
      '',
      `- Translated unreleased (${lang}).`,
      '',
      '## v1.5.4 - 2026-12-09',
      '',
      `- Translated fix (${lang}).`,
      '',
    ].join('\n');

  const blobs = new Map([['CHANGELOG.md', englishChangelog]]);
  for (const lang of LOCALES) blobs.set(`changelog/${lang}.md`, translatedChangelog(lang));

  const changelogPaths = ['CHANGELOG.md', ...LOCALES.map((lang) => `changelog/${lang}.md`)];
  const makeGitRunner = ({ headSha, diffPaths, blobMap = blobs }) => {
    return (args) => {
      if (args[0] === 'rev-parse') return `${headSha}\n`;
      if (args[0] === 'log') return '1796500000\n';
      if (args[0] === 'rev-list') return `${headSha}\n${SHA_A}\n`;
      if (args[0] === 'diff') return `${diffPaths.join('\n')}\n`;
      if (args[0] === 'show') {
        const [, spec] = args;
        const relPath = spec.slice(spec.indexOf(':') + 1);
        if (!blobMap.has(relPath)) throw new Error(`missing blob ${relPath}`);
        return blobMap.get(relPath);
      }
      if (args[0] === 'worktree') return '';
      throw new Error(`unexpected git: ${args.join(' ')}`);
    };
  };

  // Changelog-only commit on top of a CI-passed parent skips the full suite after fast pre-checks pass
  // and does not record a local pass for a suite that did not run.
  let gateCalled = false;
  const dryPassLogs = [];
  const dryPass = await runCleanLocalGate({
    commit: 'HEAD',
    dryRun: true,
    repoRoot,
    gitCommonDir,
    gitRunner: makeGitRunner({ headSha: SHA_B, diffPaths: changelogPaths }),
    checkCiPass: (sha) => (sha === SHA_A ? { source: 'ci', runId: 4242, htmlUrl: 'https://example.test/4242' } : null),
    log: (line) => dryPassLogs.push(line),
  });
  assert.equal(dryPass.ok, true);
  assert.equal(dryPass.preCheck.ok, true);
  assert.ok(dryPassLogs.some((line) => line.includes('decision: skip full suite') && line.includes('fast pre-checks passed')));

  const skipped = await runCleanLocalGate({
    commit: 'HEAD',
    repoRoot,
    gitCommonDir,
    gitRunner: makeGitRunner({ headSha: SHA_B, diffPaths: changelogPaths }),
    checkCiPass: (sha) => (sha === SHA_A ? { source: 'ci', runId: 4242, htmlUrl: 'https://example.test/4242' } : null),
    runInstall: async () => {
      throw new Error('npm ci must not run on skipped docs/changelog commit');
    },
    runGate: async () => {
      gateCalled = true;
      return { code: 0, output: '' };
    },
    log: () => {},
  });
  assert.equal(skipped.ok, true);
  assert.equal(skipped.skipped, true);
  assert.equal(skipped.skipReason, 'docs_only_since_ci_pass');
  assert.equal(gateCalled, false);
  assert.equal(findGatePass(passFile, SHA_B), null);

  // A broken released locale section fails closed during fast pre-checks (including in --dry-run)
  // and does not record a pass.
  const brokenBlobs = new Map(blobs);
  brokenBlobs.set('changelog/ko.md', '# 변경\n\n설명.\n');
  const dryFailLogs = [];
  const dryBadChangelog = await runCleanLocalGate({
    commit: 'HEAD',
    dryRun: true,
    repoRoot,
    gitCommonDir,
    gitRunner: makeGitRunner({ headSha: SHA_C, diffPaths: ['changelog/ko.md'], blobMap: brokenBlobs }),
    checkCiPass: (sha) => (sha === SHA_A ? { source: 'ci', runId: 4242, htmlUrl: null } : null),
    log: (line) => dryFailLogs.push(line),
  });
  assert.equal(dryBadChangelog.ok, false);
  assert.equal(dryBadChangelog.exitCode, 1);
  assert.equal(dryBadChangelog.preCheck.reason, 'changelog_locales');
  assert.ok(dryFailLogs.some((line) => line.includes('decision: fail fast pre-check')));
  assert.ok(!dryFailLogs.some((line) => line.includes('decision: skip')));

  const badChangelog = await runCleanLocalGate({
    commit: 'HEAD',
    repoRoot,
    gitCommonDir,
    gitRunner: makeGitRunner({ headSha: SHA_C, diffPaths: ['changelog/ko.md'], blobMap: brokenBlobs }),
    checkCiPass: (sha) => (sha === SHA_A ? { source: 'ci', runId: 4242, htmlUrl: null } : null),
    log: () => {},
  });
  assert.equal(badChangelog.ok, false);
  assert.equal(badChangelog.preCheck.reason, 'changelog_locales');
  assert.equal(findGatePass(passFile, SHA_C), null);

  // A docs-only commit with no passed ancestor (local or CI) runs the full suite.
  const noPassedAncestor = decideGateSkip({
    commitSha: SHA_C,
    passFile,
    repoRoot,
    gitRunner: makeGitRunner({ headSha: SHA_C, diffPaths: ['docs/guide.md'] }),
    checkCiPass: () => null,
  });
  assert.equal(noPassedAncestor.skip, false);
  assert.equal(noPassedAncestor.reason, 'run_full');

  // A developer machine path in a docs-only commit fails closed during fast pre-checks.
  const leakedPath = `C:\\Users\\${'tem'}${'pe'}/secret`;
  const machinePathFail = checkCommitFastPreChecks({
    commitSha: SHA_C,
    changedPaths: ['docs/guide.md'],
    existingChangedPaths: ['docs/guide.md'],
    repoRoot,
    readBlob: () => Buffer.from(`see ${leakedPath}\n`, 'utf8'),
  });
  assert.equal(machinePathFail.ok, false);
  assert.equal(machinePathFail.reason, 'machine_paths');

  // Mixing a code file with CHANGELOG.md prevents skipping.
  const codeDecision = decideGateSkip({
    commitSha: SHA_C,
    passFile,
    repoRoot,
    gitRunner: makeGitRunner({ headSha: SHA_C, diffPaths: ['CHANGELOG.md', 'src/app.mjs'] }),
    checkCiPass: (sha) => (sha === SHA_A ? { source: 'ci', runId: 4242, htmlUrl: null } : null),
  });
  assert.equal(codeDecision.skip, false);
  assert.equal(codeDecision.reason, 'run_full');
});

test('checkCiFullGatePassed avoids gh calls for unpushed commits and requires complete reconciliation', () => {
  let ghCalled = false;
  const unpushed = checkCiFullGatePassed({
    commitSha: SHA_A,
    repoRoot: '/fake',
    gitRunner: (args) => {
      if (args[0] === 'remote') return 'https://github.com/tribgames/mixdog.git\n';
      if (args[0] === 'branch') return '\n';
      throw new Error(`unexpected git: ${args.join(' ')}`);
    },
    ghRunner: () => {
      ghCalled = true;
      return '{}';
    },
  });
  assert.equal(unpushed, null);
  assert.equal(ghCalled, false);

  const proven = checkCiFullGatePassed({
    commitSha: SHA_A,
    repoRoot: '/fake',
    gitRunner: (args) => {
      if (args[0] === 'remote') return 'git@github.com:tribgames/mixdog.git\n';
      if (args[0] === 'branch') return '  origin/main\n';
      throw new Error(`unexpected git: ${args.join(' ')}`);
    },
    ghRunner: (args) => {
      if (args[1].includes('/runs?head_sha=')) {
        return JSON.stringify({
          workflow_runs: [
            {
              id: 77,
              head_sha: SHA_A,
              status: 'completed',
              conclusion: 'success',
              event: 'push',
              html_url: 'https://github.com/tribgames/mixdog/actions/runs/77',
            },
          ],
        });
      }
      return JSON.stringify([
        {
          jobs: [
            {
              name: 'complete',
              conclusion: 'success',
              steps: [
                {
                  name: 'Reconcile what the source defines with what the lanes executed',
                  conclusion: 'success',
                },
              ],
            },
          ],
        },
      ]);
    },
  });
  assert.deepEqual(proven, {
    source: 'ci',
    runId: 77,
    htmlUrl: 'https://github.com/tribgames/mixdog/actions/runs/77',
  });

  // A gh/API failure falls back cleanly to null (and therefore a full run).
  const ghFailed = checkCiFullGatePassed({
    commitSha: SHA_A,
    repoRoot: '/fake',
    gitRunner: (args) => {
      if (args[0] === 'remote') return 'https://github.com/tribgames/mixdog.git\n';
      if (args[0] === 'branch') return '  origin/main\n';
      throw new Error(`unexpected git: ${args.join(' ')}`);
    },
    ghRunner: () => {
      throw new Error('gh: network unreachable');
    },
  });
  assert.equal(ghFailed, null);

  const fallbackDecision = decideGateSkip({
    commitSha: SHA_B,
    passFile: null,
    repoRoot: '/fake',
    gitRunner: (args) => {
      if (args[0] === 'rev-list') return `${SHA_B}\n${SHA_A}\n`;
      if (args[0] === 'diff') return 'docs/testing.md\n';
      if (args[0] === 'remote') return 'https://github.com/tribgames/mixdog.git\n';
      if (args[0] === 'branch') return '  origin/main\n';
      throw new Error(`unexpected git: ${args.join(' ')}`);
    },
    checkCiPass: (sha) =>
      checkCiFullGatePassed({
        commitSha: sha,
        repoRoot: '/fake',
        gitRunner: (args) => {
          if (args[0] === 'remote') return 'https://github.com/tribgames/mixdog.git\n';
          if (args[0] === 'branch') return '  origin/main\n';
          return '';
        },
        ghRunner: () => {
          throw new Error('gh: auth token expired');
        },
      }),
  });
  assert.equal(fallbackDecision.skip, false);
  assert.equal(fallbackDecision.reason, 'run_full');
});

test('pruneStaleGateWorktrees removes dead-PID gate worktrees and never touches live or unrelated worktrees', async (t) => {
  // Spawn a real short-lived process to verify OS-level isProcessAlive on both live and dead PIDs.
  const deadChild = spawnSync(process.execPath, ['-e', '0'], { windowsHide: true });
  assert.ok(Number.isInteger(deadChild.pid) && deadChild.pid > 0);
  assert.equal(isProcessAlive(process.pid), true);
  assert.equal(isProcessAlive(deadChild.pid), false);

  assert.deepEqual(parseGateWorktreeName('.mixdog-gate-worktree-d4df4f3-12345-a1b2c3'), { pid: 12345 });
  assert.equal(parseGateWorktreeName('.mixdog-gate-worktree-manual'), null);
  assert.equal(parseGateWorktreeName('mixdog-feature'), null);

  const parent = await mkdtemp(join(tmpdir(), 'mixdog-gate-prune-test-'));
  t.after(() => rm(parent, { recursive: true, force: true }));
  const mainCheckoutRoot = join(parent, 'mixdog');
  const gitCommonDir = join(mainCheckoutRoot, '.git');
  await mkdir(gitCommonDir, { recursive: true });

  const deadPid = 999_991;
  const livePid = 999_992;
  const deadOnDisk = join(parent, `.mixdog-gate-worktree-aaaaaaa-${deadPid}-111111`);
  const deadRegisteredMissing = join(parent, `.mixdog-gate-worktree-bbbbbbb-${deadPid}-222222`);
  const liveOnDisk = join(parent, `.mixdog-gate-worktree-ccccccc-${livePid}-333333`);
  const unrelatedWorktree = join(parent, 'mixdog-other');
  const nonMatchingPrefix = join(parent, '.mixdog-gate-worktree-manual');
  const matchingPlainFile = join(parent, `.mixdog-gate-worktree-ddddddd-${deadPid}-444444`);
  const currentWorktree = join(parent, `.mixdog-gate-worktree-eeeeeee-${deadPid}-555555`);

  await mkdir(deadOnDisk);
  await mkdir(liveOnDisk);
  await mkdir(unrelatedWorktree);
  await mkdir(nonMatchingPrefix);
  await mkdir(currentWorktree);
  await writeFile(matchingPlainFile, 'not a directory');

  const porcelain = [
    `worktree ${mainCheckoutRoot}`,
    'HEAD 1111111111111111111111111111111111111111',
    '',
    `worktree ${deadOnDisk}`,
    'detached',
    '',
    `worktree ${deadRegisteredMissing}`,
    'detached',
    'prunable gitdir file points to non-existent location',
    '',
    `worktree ${liveOnDisk}`,
    'detached',
    '',
    `worktree ${unrelatedWorktree}`,
    'branch refs/heads/feature',
    '',
  ].join('\n');

  const cleaned = [];
  const result = pruneStaleGateWorktrees({
    repoRoot: mainCheckoutRoot,
    mainCheckoutRoot,
    currentWorktreePath: currentWorktree,
    gitRunner: (args) => {
      if (args[0] === 'worktree' && args[1] === 'list') return porcelain;
      return '';
    },
    isPidAlive: (pid) => pid === livePid,
    cleanup: ({ worktreePath }) => {
      cleaned.push(worktreePath);
      if (existsSync(worktreePath)) rmSync(worktreePath, { recursive: true, force: true });
    },
    log: () => {},
  });

  assert.deepEqual(cleaned.sort(), [deadOnDisk, deadRegisteredMissing].sort());
  assert.deepEqual(
    result.kept.map((entry) => entry.path),
    [liveOnDisk]
  );
  assert.equal(existsSync(deadOnDisk), false);
  assert.equal(existsSync(liveOnDisk), true);
  assert.equal(existsSync(unrelatedWorktree), true);
  assert.equal(existsSync(nonMatchingPrefix), true);
  assert.equal(existsSync(matchingPlainFile), true);
  assert.equal(existsSync(currentWorktree), true);
  await rm(currentWorktree, { recursive: true, force: true });

  // Even a skipped run prunes dead-PID leftovers from an earlier killed run; dry-run does not.
  const leftoverDir = join(parent, `.mixdog-gate-worktree-fffffff-${deadPid}-666666`);
  await mkdir(leftoverDir);
  recordGatePass(gatePassFilePath(gitCommonDir), SHA_A, { passedAt: '2026-12-10T00:00:00.000Z' });
  const dryRun = await runCleanLocalGate({
    commit: 'HEAD',
    dryRun: true,
    repoRoot: mainCheckoutRoot,
    gitCommonDir,
    gitRunner: (args) => {
      if (args[0] === 'rev-parse') return `${SHA_A}\n`;
      if (args[0] === 'log') return '1796500000\n';
      throw new Error(`dry-run must not run git ${args.join(' ')}`);
    },
    isPidAlive: () => false,
    log: () => {},
  });
  assert.equal(dryRun.ok, true);
  assert.equal(existsSync(leftoverDir), true, 'dry-run must not delete leftover worktrees');

  const prunedPaths = [];
  const skippedRun = await runCleanLocalGate({
    commit: 'HEAD',
    repoRoot: mainCheckoutRoot,
    gitCommonDir,
    gitRunner: (args) => {
      if (args[0] === 'rev-parse') return `${SHA_A}\n`;
      if (args[0] === 'log') return '1796500000\n';
      if (args[0] === 'worktree') return '';
      throw new Error(`unexpected git: ${args.join(' ')}`);
    },
    isPidAlive: (pid) => pid === livePid,
    cleanup: ({ worktreePath }) => {
      prunedPaths.push(worktreePath);
      if (existsSync(worktreePath)) rmSync(worktreePath, { recursive: true, force: true });
    },
    log: () => {},
  });
  assert.equal(skippedRun.skipped, true);
  assert.deepEqual(prunedPaths, [leftoverDir]);
  assert.equal(existsSync(leftoverDir), false);

  // A stale worktree whose removal fails (e.g. locked files on Windows) logs a warning with its path,
  // is not counted in removed, and does not abort pruning or the run.
  const lockedDir = join(parent, `.mixdog-gate-worktree-1111111-${deadPid}-777777`);
  const removableDir = join(parent, `.mixdog-gate-worktree-2222222-${deadPid}-888888`);
  await mkdir(lockedDir);
  await mkdir(removableDir);
  const pruneLogs = [];
  const partialPrune = pruneStaleGateWorktrees({
    repoRoot: mainCheckoutRoot,
    mainCheckoutRoot,
    gitRunner: () => '',
    isPidAlive: (pid) => pid === livePid,
    cleanup: ({ worktreePath }) => {
      if (worktreePath === lockedDir) return false;
      rmSync(worktreePath, { recursive: true, force: true });
      return true;
    },
    log: (line) => pruneLogs.push(line),
  });
  assert.deepEqual(
    partialPrune.removed.map((entry) => entry.path),
    [removableDir]
  );
  assert.deepEqual(
    partialPrune.failed.map((entry) => entry.path),
    [lockedDir]
  );
  assert.equal(existsSync(removableDir), false);
  assert.equal(existsSync(lockedDir), true);
  assert.ok(pruneLogs.some((line) => line.includes('warning:') && line.includes(lockedDir)));
});
