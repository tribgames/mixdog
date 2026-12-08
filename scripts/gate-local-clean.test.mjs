import assert from 'node:assert/strict';
import { existsSync, rmSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';

import {
  INSTALL_DIRS,
  NATIVE_DLL_REL,
  decideNativeDllCopy,
  defaultTsxCacheDir,
  defaultWorktreePath,
  parseArgs,
  resolveMainCheckoutRoot,
  runCleanLocalGate,
  runParallelInstalls,
} from './gate-local-clean.mjs';
import { findGatePass, gatePassFilePath, readGatePasses, recordGatePass } from './lib/gate-pass-record.mjs';

const SHA_A = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const SHA_B = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';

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
