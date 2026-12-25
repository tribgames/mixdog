import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, rmSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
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
  markGateWorktree,
  parseGateWorktreeName,
  pruneStaleGateWorktrees,
  readGateWorktreeOwner,
  resolveMainCheckoutRoot,
  runCleanLocalGate,
  runParallelInstalls,
} from './gate-local-clean.mjs';
import {
  beginGateRun,
  findGatePass,
  gatePassFilePath,
  readGatePasses,
  recordGatePass,
} from './lib/gate-pass-record.mjs';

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
  const controller = new AbortController();
  let runPromise = null;
  // The grandchild ends with its connection to this server and the child with the grandchild, so neither outlives the
  // test when the run under test leaves them.
  const links = [];
  const server = createServer((link) => {
    link.on('error', () => {});
    links.push(link);
  });
  t.after(async () => {
    controller.abort();
    const closed = new Promise((done) => server.close(done));
    for (const link of links) link.end();
    await closed;
    await runPromise?.catch(() => {});
    await rm(dir, { recursive: true, force: true });
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const ready = once(server, 'connection').then(async ([link]) => Number(String((await once(link, 'data'))[0])));
  const gitCommonDir = join(dir, 'repo', '.git');
  const repoRoot = join(dir, 'repo');
  const worktreeDir = join(dir, 'wt-abort');
  await mkdir(gitCommonDir, { recursive: true });
  await mkdir(worktreeDir, { recursive: true });

  // Child spawns a grandchild holding an open file handle inside worktreeDir;
  // on Windows, worktreeDir cannot be deleted while the grandchild is still alive.
  const childScript = join(dir, 'hold-tree.mjs');
  const grandchildScript = join(dir, 'hold-lock.mjs');
  await writeFile(
    grandchildScript,
    [
      "import { openSync } from 'node:fs';",
      "import { connect } from 'node:net';",
      "import { join } from 'node:path';",
      'const [wt, port] = process.argv.slice(2);',
      "openSync(join(wt, 'held.lock'), 'w');",
      "const link = connect({ port: Number(port), host: '127.0.0.1', allowHalfOpen: true });",
      'link.write(String(process.pid));',
      "for (const event of ['end', 'error', 'close']) link.on(event, () => process.exit());",
      'link.resume();',
    ].join('\n')
  );
  await writeFile(
    childScript,
    [
      "import { spawn } from 'node:child_process';",
      'const [grandchildPath, wt, port] = process.argv.slice(2);',
      // Windows ends a Node child with its parent unless it is detached, which would hide a tree left running.
      'const options = { stdio: "ignore", windowsHide: true, detached: process.platform === "win32" };',
      'const grandchild = spawn(process.execPath, [grandchildPath, wt, port], options);',
      'setInterval(() => { if (grandchild.exitCode !== null) process.exit(0); }, 50);',
    ].join('\n')
  );

  const order = [];
  let copyCalled = false;
  let gateCalled = false;

  runPromise = runCleanLocalGate({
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
      const args = [childScript, grandchildScript, worktreeDir, String(server.address().port)];
      const res = await spawnTracked(process.execPath, args, {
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

  const grandchildPid = await Promise.race([ready, runPromise.then(() => null)]);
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

test('a failed run of a commit withdraws its earlier pass, so the next run does not skip on it', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-fail-after-pass-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const repoRoot = join(dir, 'repo');
  const gitCommonDir = join(repoRoot, '.git');
  await mkdir(gitCommonDir, { recursive: true });
  const passFile = gatePassFilePath(gitCommonDir);
  const gitRunner = (args) => {
    if (args[0] === 'rev-parse') return `${SHA_A}\n`;
    if (args[0] === 'log') return '1796500000\n';
    return '';
  };
  const gateRuns = [];
  const run = (options) =>
    runCleanLocalGate({
      commit: 'HEAD',
      worktreeDir: join(dir, 'wt'),
      repoRoot,
      gitCommonDir,
      gitRunner,
      checkCiPass: () => null,
      runInstall: async (installDir) => ({ dir: installDir, code: 0, output: '' }),
      cleanup: () => {},
      log: () => {},
      ...options,
    });
  const gate = (code) => async () => {
    gateRuns.push(code);
    return { code, output: '' };
  };

  assert.equal((await run({ runGate: gate(0) })).ok, true);
  assert.ok(findGatePass(passFile, SHA_A));
  assert.equal((await run({ force: true, runGate: gate(1) })).ok, false);
  assert.equal(findGatePass(passFile, SHA_A), null, 'the failure withdrew the pass');
  const after = await run({ runGate: gate(1) });
  assert.equal(after.skipped, undefined, 'the next run runs the suite');
  assert.equal(after.ok, false);
  assert.deepEqual(gateRuns, [0, 1, 1]);

  // A run that ends before the gate (npm ci fails and throws, or a step throws) withdraws the pass as well.
  const failingInstall = async (installDir) => ({ dir: installDir, code: installDir === '.' ? 1 : 0, output: 'npm ERR!' });
  const throwingGate = async () => {
    throw new Error('gate crashed');
  };
  for (const failing of [{ runInstall: failingInstall }, { runGate: throwingGate }]) {
    assert.equal((await run({ runGate: gate(0) })).ok, true);
    assert.ok(findGatePass(passFile, SHA_A));
    await assert.rejects(run({ force: true, ...failing }));
    assert.equal(findGatePass(passFile, SHA_A), null, 'the interrupted run withdrew the pass');
    gateRuns.length = 0;
    const next = await run({ runGate: gate(1) });
    assert.equal(next.skipped, undefined, 'the next run runs the suite');
    assert.deepEqual(gateRuns, [1]);
  }
});

test('overlapping runs of one commit: a pass on file never predates a failed run that ended after it', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-overlap-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const repoRoot = join(dir, 'repo');
  const gitCommonDir = join(repoRoot, '.git');
  await mkdir(gitCommonDir, { recursive: true });
  const passFile = gatePassFilePath(gitCommonDir);
  const gitRunner = (args) => {
    if (args[0] === 'rev-parse') return `${SHA_A}\n`;
    if (args[0] === 'log') return '1796500000\n';
    return '';
  };
  // A run whose gate ends with `code` when the test says so.
  const started = (name) => {
    let finish;
    let entered;
    const inGate = new Promise((resolve) => {
      entered = resolve;
    });
    const done = runCleanLocalGate({
      commit: 'HEAD',
      force: true,
      worktreeDir: join(dir, name),
      repoRoot,
      gitCommonDir,
      gitRunner,
      checkCiPass: () => null,
      runInstall: async (installDir) => ({ dir: installDir, code: 0, output: '' }),
      runGate: () =>
        new Promise((resolve) => {
          finish = (code) => resolve({ code, output: '' });
          entered();
        }),
      cleanup: () => {},
      log: () => {},
    });
    return {
      inGate,
      finish: (code) => {
        finish(code);
        return done;
      },
    };
  };

  recordGatePass(passFile, SHA_A);
  // A passes and ends first, B fails after it: no pass stays.
  let a = started('wt-a');
  let b = started('wt-b');
  await Promise.all([a.inGate, b.inGate]);
  assert.equal(findGatePass(passFile, SHA_A), null, 'both runs withdrew the pass as they started');
  assert.equal((await a.finish(0)).ok, true);
  assert.equal((await b.finish(1)).ok, false);
  assert.equal(findGatePass(passFile, SHA_A), null, 'the pass A recorded is not outlived by B failing after it');

  // B fails first, A passes after it: A's pass, which ended later, stands.
  a = started('wt-a2');
  b = started('wt-b2');
  await Promise.all([a.inGate, b.inGate]);
  assert.equal((await b.finish(1)).ok, false);
  assert.equal((await a.finish(0)).ok, true);
  assert.ok(findGatePass(passFile, SHA_A));

  // A run whose process ended without closing its run (it was killed) is a failure that ended before now.
  const deadChild = spawnSync(process.execPath, ['-e', '0'], { windowsHide: true });
  beginGateRun(passFile, SHA_A, { pid: deadChild.pid });
  assert.equal(findGatePass(passFile, SHA_A), null);
  a = started('wt-a3');
  await a.inGate;
  assert.equal((await a.finish(0)).ok, true);
  assert.ok(findGatePass(passFile, SHA_A));
});

test('a lock left empty or cut short by an ended writer does not block the next run', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-lock-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const repoRoot = join(dir, 'repo');
  const gitCommonDir = join(repoRoot, '.git');
  await mkdir(gitCommonDir, { recursive: true });
  const passFile = gatePassFilePath(gitCommonDir);
  const record = new URL('./lib/gate-pass-record.mjs', import.meta.url).href;
  for (const left of ['', `{"pid":${process.pid}`.slice(0, 9)]) {
    await writeFile(`${passFile}.lock`, left);
    // In a process of its own: a lock nobody reclaims would hold it forever, and the timeout only ends that failure.
    const child = spawnSync(
      process.execPath,
      [
        '--input-type=module',
        '-e',
        `const { beginGateRun, endGateRun } = await import(${JSON.stringify(record)}); const id = beginGateRun(${JSON.stringify(passFile)}, '${SHA_A}'); console.log(JSON.stringify(endGateRun(${JSON.stringify(passFile)}, id, { passed: true })));`,
      ],
      { encoding: 'utf8', timeout: 60_000, windowsHide: true }
    );
    assert.equal(child.status, 0, `left ${JSON.stringify(left)}: ${child.error?.message ?? child.stderr}`);
    assert.deepEqual(JSON.parse(child.stdout), { recorded: true });
    assert.equal(existsSync(`${passFile}.lock`), false);
  }
  // A run in this process goes through the same reclaimed lock.
  await writeFile(`${passFile}.lock`, '');
  const result = await runCleanLocalGate({
    commit: 'HEAD',
    force: true,
    worktreeDir: join(dir, 'wt'),
    repoRoot,
    gitCommonDir,
    gitRunner: (args) => (args[0] === 'rev-parse' ? `${SHA_A}\n` : args[0] === 'log' ? '1796500000\n' : ''),
    checkCiPass: () => null,
    runInstall: async (installDir) => ({ dir: installDir, code: 0, output: '' }),
    runGate: async () => ({ code: 0, output: '' }),
    cleanup: () => {},
    log: () => {},
  });
  assert.equal(result.ok, true);
  assert.ok(findGatePass(passFile, SHA_A));
});

test('a pass record that cannot be read stops the run; one that is not a record is replaced', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-unreadable-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const repoRoot = join(dir, 'repo');
  const gitCommonDir = join(repoRoot, '.git');
  await mkdir(gitCommonDir, { recursive: true });
  const passFile = gatePassFilePath(gitCommonDir);
  let gateCalls = 0;
  const run = () =>
    runCleanLocalGate({
      commit: 'HEAD',
      force: true,
      worktreeDir: join(dir, 'wt'),
      repoRoot,
      gitCommonDir,
      gitRunner: (args) => (args[0] === 'rev-parse' ? `${SHA_A}\n` : args[0] === 'log' ? '1796500000\n' : ''),
      checkCiPass: () => null,
      runInstall: async (installDir) => ({ dir: installDir, code: 0, output: '' }),
      runGate: async () => {
        gateCalls += 1;
        return { code: 1, output: '' };
      },
      cleanup: () => {},
      log: () => {},
    });

  // Unreadable (here a folder where the record belongs): the run stops before anything else, the record untouched.
  await mkdir(passFile);
  await writeFile(join(passFile, 'held'), 'x');
  await assert.rejects(run(), /cannot be read/);
  assert.equal(gateCalls, 0);
  assert.equal(await readFile(join(passFile, 'held'), 'utf8'), 'x');
  await rm(passFile, { recursive: true });

  // Bytes that are not a record: replaced, so what they held is known to be gone, and the run goes on.
  await writeFile(passFile, `{"passes":{"${SHA_A}":{"passedAt":"2026-12-01T00:00:00.000Z"}}`);
  assert.equal((await run()).ok, false);
  assert.equal(gateCalls, 1);
  assert.deepEqual(JSON.parse(await readFile(passFile, 'utf8')).passes, {});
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
  assert.equal(isGateNoOpPath('changelog/pictures/release-default.png'), true);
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

  // A banner whose picture the commit lacks fails the same way.
  const item = ['<!-- release banner', 'title: A', 'text: B', 'picture: gone.png', 'alt: C', '-->', ''].join('\n');
  const bannerBlobs = new Map(blobs);
  bannerBlobs.set('CHANGELOG.md', englishChangelog.replace('- Fixed a bug.', `${item}\n- Fixed a bug.`));
  const missingPicture = await runCleanLocalGate({
    commit: 'HEAD',
    dryRun: true,
    repoRoot,
    gitCommonDir,
    gitRunner: makeGitRunner({ headSha: SHA_C, diffPaths: ['CHANGELOG.md'], blobMap: bannerBlobs }),
    checkCiPass: (sha) => (sha === SHA_A ? { source: 'ci', runId: 4242, htmlUrl: null } : null),
    log: () => {},
  });
  assert.match(missingPicture.preCheck.message, /CHANGELOG\.md: v1\.5\.4 .*changelog\/pictures\/gone\.png does not exist/);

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

test('pruneStaleGateWorktrees removes only a clean, unlocked worktree an ended gate run of this repository made', async (t) => {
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
  const git = (args, cwd) =>
    execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], {
      cwd,
      encoding: 'utf8',
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
  const repo = async (name) => {
    const root = join(parent, name);
    await mkdir(root);
    git(['init', '-q'], root);
    await writeFile(join(root, 'tracked.txt'), 'x');
    git(['add', '-A'], root);
    git(['commit', '-qm', 'base'], root);
    return root;
  };
  const mainCheckoutRoot = await repo('mixdog');
  const otherRepo = await repo('other');
  const deadPid = 999_991;
  const livePid = 999_992;
  const worktree = (name, { root = mainCheckoutRoot, pid = deadPid, mark = true } = {}) => {
    const path = join(parent, name);
    git(['worktree', 'add', '-q', '--detach', path, 'HEAD'], root);
    if (mark) markGateWorktree({ worktreePath: path, pid });
    return path;
  };

  const stale = worktree(`.mixdog-gate-worktree-aaaaaaa-${deadPid}-111111`);
  const live = worktree(`.mixdog-gate-worktree-bbbbbbb-${livePid}-222222`, { pid: livePid });
  const locked = worktree(`.mixdog-gate-worktree-ccccccc-${deadPid}-333333`);
  git(['worktree', 'lock', locked], mainCheckoutRoot);
  const changed = worktree(`.mixdog-gate-worktree-ddddddd-${deadPid}-444444`);
  await writeFile(join(changed, 'kept-for-investigation.log'), 'why it failed');
  const unmarked = worktree(`.mixdog-gate-worktree-eeeeeee-${deadPid}-555555`, { mark: false });
  const refused = worktree(`.mixdog-gate-worktree-fffffff-${deadPid}-666666`);
  const current = worktree(`.mixdog-gate-worktree-1111111-${deadPid}-777777`);
  const otherRepos = worktree(`.mixdog-gate-worktree-2222222-${deadPid}-888888`, { root: otherRepo });
  const unregistered = join(parent, `.mixdog-gate-worktree-3333333-${deadPid}-999999`);
  await mkdir(unregistered);
  await writeFile(join(unregistered, 'notes.txt'), 'not a worktree');

  const removeCalls = [];
  const logs = [];
  const result = pruneStaleGateWorktrees({
    repoRoot: mainCheckoutRoot,
    mainCheckoutRoot,
    currentWorktreePath: current,
    gitRunner: (args, cwd) => {
      if (args[0] === 'worktree' && args[1] === 'remove') {
        removeCalls.push(args);
        if (args.includes(refused)) throw new Error('git refused');
      }
      return git(args, cwd);
    },
    isPidAlive: (pid) => pid === livePid,
    log: (line) => logs.push(line),
  });

  assert.deepEqual(
    result.removed.map((entry) => entry.path),
    [stale]
  );
  assert.deepEqual(
    result.failed.map((entry) => entry.path),
    [refused]
  );
  assert.deepEqual(result.kept.map((entry) => [entry.path, entry.reason]).sort(), [
    [changed, 'it has changes'],
    [live, `its gate run (pid ${livePid}) is still running`],
    [locked, 'it is locked'],
    [unmarked, 'no record that a gate run made it'],
  ].sort());
  assert.ok(
    removeCalls.every((args) => !args.includes('--force')),
    'git is never told to remove what it would refuse'
  );
  assert.equal(existsSync(stale), false);
  for (const path of [live, locked, changed, unmarked, refused, current, otherRepos, unregistered]) {
    assert.equal(existsSync(path), true, path);
  }
  assert.equal(await readFile(join(changed, 'kept-for-investigation.log'), 'utf8'), 'why it failed');
  assert.equal(await readFile(join(unregistered, 'notes.txt'), 'utf8'), 'not a worktree');
  for (const path of [live, locked, changed, unmarked, refused]) {
    assert.ok(
      logs.some((line) => line.includes(path)),
      `${path} is reported`
    );
  }

  // A gate run marks the worktree it makes; once that run has ended, the next run's sweep removes it.
  const madePath = join(parent, `.mixdog-gate-worktree-4444444-${process.pid}-aaaaaa`);
  const commitSha = git(['rev-parse', 'HEAD'], mainCheckoutRoot).trim();
  const made = await runCleanLocalGate({
    commit: 'HEAD',
    worktreeDir: madePath,
    repoRoot: mainCheckoutRoot,
    gitCommonDir: join(mainCheckoutRoot, '.git'),
    gitRunner: (args, cwd) => (args[0] === 'log' ? '1796500000\n' : git(args, cwd)),
    checkCiPass: () => null,
    statFile: () => null,
    isPidAlive: (pid) => pid === livePid,
    runInstall: async (installDir) => ({ dir: installDir, code: 0, output: '' }),
    runGate: async () => ({ code: 1, output: '' }),
    cleanup: () => {},
    log: () => {},
  });
  assert.equal(made.commitSha, commitSha);
  assert.deepEqual(readGateWorktreeOwner(madePath), { pid: process.pid, worktree: resolve(madePath) });
  const next = pruneStaleGateWorktrees({
    repoRoot: mainCheckoutRoot,
    mainCheckoutRoot,
    gitRunner: git,
    isPidAlive: (pid) => pid === livePid,
    log: () => {},
  });
  assert.ok(next.removed.some((entry) => entry.path === madePath));
  assert.equal(existsSync(madePath), false);
});
