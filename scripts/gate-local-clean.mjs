#!/usr/bin/env node
// End-to-end clean-worktree runner for the local pre-release gate:
//   1. Creates a detached git worktree beside the repo root (never under %TEMP%).
//   2. Runs `npm ci` in root, apps/desktop, and packages/protocol-client in parallel.
//   3. Copies native/mixdog-main-native/target/release/mixdog_main_native.dll from
//      the main checkout when native/mixdog-main-native has no commit newer than it.
//   4. Runs scripts/gate-local.mjs inside the worktree.
//   5. Records a pass for the commit beside .git/mixdog-gate-timings.json.
//   6. Removes the worktree on completion, failure, or signal.
//
// Usage:
//   node scripts/gate-local-clean.mjs [<commit>] [--test-concurrency=<N>] [--worktree-dir=<path>] [--dry-run]
import { execFileSync, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, realpathSync, statSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { gatePassFilePath, recordGatePass, resolveGitCommonDir } from './lib/gate-pass-record.mjs';
import { removeTempDirSync } from './lib/stale-temp.mjs';

export const INSTALL_DIRS = Object.freeze(['.', 'apps/desktop', 'packages/protocol-client']);
export const NATIVE_DIR_REL = 'native/mixdog-main-native';
export const NATIVE_DLL_REL = join('native', 'mixdog-main-native', 'target', 'release', 'mixdog_main_native.dll');

const SHA_RE = /^[0-9a-f]{40}$/;
const repoDefaultRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');

export function parseArgs(argv) {
  let commit = 'HEAD';
  let commitExplicit = false;
  let worktreeDir = null;
  let testConcurrency = null;
  let dryRun = false;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--dry-run') {
      dryRun = true;
    } else if (arg.startsWith('--commit=')) {
      commit = arg.slice('--commit='.length);
      commitExplicit = true;
    } else if (arg === '--commit' && argv[i + 1]) {
      commit = argv[++i];
      commitExplicit = true;
    } else if (arg.startsWith('--worktree-dir=')) {
      worktreeDir = arg.slice('--worktree-dir='.length);
    } else if (arg === '--worktree-dir' && argv[i + 1]) {
      worktreeDir = argv[++i];
    } else if (arg.startsWith('--test-concurrency=')) {
      testConcurrency = arg.slice('--test-concurrency='.length);
    } else if (arg === '--test-concurrency' && argv[i + 1]) {
      testConcurrency = argv[++i];
    } else if (!arg.startsWith('-') && !commitExplicit) {
      commit = arg;
      commitExplicit = true;
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }

  return { commit, worktreeDir, testConcurrency, dryRun };
}

export function resolveMainCheckoutRoot(gitCommonDir, fallbackRoot) {
  if (gitCommonDir && basename(gitCommonDir) === '.git') return dirname(gitCommonDir);
  return fallbackRoot;
}

export function defaultWorktreePath({
  repoRoot,
  commitSha,
  pid = process.pid,
  suffix = randomBytes(3).toString('hex'),
}) {
  const short = String(commitSha ?? 'head').slice(0, 7);
  return join(dirname(resolve(repoRoot)), `.mixdog-gate-worktree-${short}-${pid}-${suffix}`);
}

export function defaultTsxCacheDir(mainCheckoutRoot) {
  return join(resolve(mainCheckoutRoot), 'node_modules', '.cache', 'mixdog-tests');
}

export function decideNativeDllCopy({ platform = process.platform, dllExists, dllMtimeMs, latestNativeCommitTimeSec }) {
  if (platform !== 'win32') {
    return { copy: false, reason: 'DLL copy applies only on Windows' };
  }
  if (!dllExists) {
    return { copy: false, reason: `${NATIVE_DLL_REL} not found in main checkout` };
  }
  if (
    typeof latestNativeCommitTimeSec === 'number' &&
    Number.isFinite(latestNativeCommitTimeSec) &&
    dllMtimeMs < latestNativeCommitTimeSec * 1000
  ) {
    return {
      copy: false,
      reason: `${NATIVE_DIR_REL} has a commit (${new Date(latestNativeCommitTimeSec * 1000).toISOString()}) newer than ${NATIVE_DLL_REL} (${new Date(dllMtimeMs).toISOString()})`,
    };
  }
  return {
    copy: true,
    reason: `${NATIVE_DLL_REL} is at least as new as the latest commit in ${NATIVE_DIR_REL}`,
  };
}

function defaultGit(args, cwd) {
  return execFileSync('git', args, {
    cwd,
    encoding: 'utf8',
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
}

export function killProcessTree(child, { platform = process.platform, graceMs = 2_000 } = {}) {
  if (!child || child.exitCode !== null || child.signalCode !== null || !child.pid) {
    return Promise.resolve();
  }
  const exited = new Promise((resolvePromise) => {
    if (child.exitCode !== null || child.signalCode !== null) {
      resolvePromise();
      return;
    }
    child.once('close', resolvePromise);
    child.once('error', resolvePromise);
  });

  if (platform === 'win32') {
    const killer = new Promise((resolvePromise) => {
      const proc = spawn('taskkill', ['/PID', String(child.pid), '/T', '/F'], {
        windowsHide: true,
        stdio: 'ignore',
      });
      proc.on('error', resolvePromise);
      proc.on('close', resolvePromise);
    });
    return Promise.all([killer, exited]).then(() => {});
  }

  const sendPosix = (sig) => {
    try {
      process.kill(-child.pid, sig);
    } catch {
      try {
        child.kill(sig);
      } catch {
        // Already exited.
      }
    }
  };
  // A descendant is no child of this process, so no event tells its end: the group is asked until it has no member.
  // Only ESRCH says so: macOS answers EPERM for a group whose last members ended and are not reaped yet.
  const groupGone = () => {
    try {
      process.kill(-child.pid, 0);
      return false;
    } catch (error) {
      return error.code === 'ESRCH';
    }
  };
  sendPosix('SIGTERM');
  return new Promise((resolvePromise) => {
    const timer = setTimeout(() => sendPosix('SIGKILL'), graceMs);
    timer.unref?.();
    exited.then(() => {
      const poll = setInterval(() => {
        if (!groupGone()) return;
        clearInterval(poll);
        clearTimeout(timer);
        resolvePromise();
      }, 20);
    });
  });
}

export async function stopTrackedChildren(
  activeChildren,
  { platform = process.platform, killTree = killProcessTree } = {}
) {
  const entries = [...activeChildren];
  if (entries.length === 0) return;
  await Promise.allSettled(
    entries.map(async (entry) => {
      await killTree(entry.child, { platform });
      await entry.exited;
    })
  );
}

function defaultSpawnAsync(command, args, options, { activeChildren, platform = process.platform } = {}) {
  return new Promise((resolvePromise) => {
    const child = spawn(command, args, {
      ...options,
      // On POSIX, put each child in its own process group so SIGTERM/SIGKILL reaches its whole tree.
      detached: platform !== 'win32',
      windowsHide: true,
    });
    let output = '';
    if (child.stdout) child.stdout.on('data', (chunk) => (output += chunk));
    if (child.stderr) child.stderr.on('data', (chunk) => (output += chunk));
    let settled = false;
    let resolveExited;
    const exited = new Promise((res) => {
      resolveExited = res;
    });
    const entry = { child, exited };
    activeChildren?.add(entry);
    const finish = (result) => {
      if (settled) return;
      settled = true;
      activeChildren?.delete(entry);
      resolveExited();
      resolvePromise(result);
    };
    child.on('error', (error) => finish({ code: 1, output: `${output}\n${error.stack ?? error.message}` }));
    child.on('close', (code) => finish({ code: code ?? 1, output }));
  });
}

export async function runParallelInstalls(
  worktreePath,
  { installDirs = INSTALL_DIRS, runInstall, activeChildren, platform = process.platform, log = console.log } = {}
) {
  const runner =
    runInstall ??
    (async (dir) => {
      const startedAt = Date.now();
      const targetDir = join(worktreePath, dir);
      log(`[gate:local:clean] starting npm ci in ${dir}`);
      const result = await defaultSpawnAsync(
        'npm',
        ['ci'],
        {
          cwd: targetDir,
          shell: true,
          stdio: ['ignore', 'pipe', 'pipe'],
        },
        { activeChildren, platform }
      );
      const elapsedSec = ((Date.now() - startedAt) / 1000).toFixed(1);
      log(
        `[gate:local:clean] npm ci in ${dir}: ${result.code === 0 ? 'ok' : `FAIL (exit ${result.code})`} (${elapsedSec}s)`
      );
      return { dir, ...result };
    });

  const results = await Promise.all(installDirs.map((dir) => runner(dir)));
  const failed = results.filter((entry) => entry.code !== 0);
  if (failed.length > 0) {
    const detail = failed
      .map((entry) => {
        const tail = (entry.output ?? '').trim().split(/\r?\n/).slice(-15).join('\n');
        return `npm ci in ${entry.dir} failed (exit ${entry.code})${tail ? `:\n${tail}` : ''}`;
      })
      .join('\n\n');
    throw new Error(detail);
  }
  return results;
}

export function cleanupWorktree({ repoRoot, worktreePath, gitRunner = defaultGit, log = console.log }) {
  try {
    gitRunner(['worktree', 'remove', '--force', worktreePath], repoRoot);
  } catch (error) {
    log(`[gate:local:clean] git worktree remove fallback for ${worktreePath}: ${error.message}`);
  }
  if (existsSync(worktreePath)) {
    removeTempDirSync(worktreePath);
  }
  try {
    gitRunner(['worktree', 'prune'], repoRoot);
  } catch {
    // Non-fatal: the directory itself has been removed.
  }
}

export async function runCleanLocalGate({
  commit = 'HEAD',
  worktreeDir = null,
  testConcurrency = null,
  dryRun = false,
  repoRoot = repoDefaultRoot,
  platform = process.platform,
  gitRunner = defaultGit,
  gitCommonDir = undefined,
  statFile = (filePath) => (existsSync(filePath) ? statSync(filePath) : null),
  copyFile = (src, dest) => {
    mkdirSync(dirname(dest), { recursive: true });
    copyFileSync(src, dest);
  },
  runInstall = undefined,
  runGate = undefined,
  recordPass = recordGatePass,
  cleanup = cleanupWorktree,
  killTree = killProcessTree,
  abortSignal = undefined,
  onSignalExit = (code) => process.exit(code),
  env = process.env,
  log = console.log,
} = {}) {
  const startedAt = Date.now();
  const commitSha = gitRunner(['rev-parse', '--verify', `${commit}^{commit}`], repoRoot).trim();
  if (!SHA_RE.test(commitSha)) {
    throw new Error(`could not resolve commit ${JSON.stringify(commit)} (got ${JSON.stringify(commitSha)})`);
  }

  const resolvedCommonDir = gitCommonDir === undefined ? resolveGitCommonDir(repoRoot) : gitCommonDir;
  const mainCheckoutRoot = resolveMainCheckoutRoot(resolvedCommonDir, repoRoot);
  const passFile = gatePassFilePath(resolvedCommonDir);
  const targetWorktree = worktreeDir ? resolve(worktreeDir) : defaultWorktreePath({ repoRoot, commitSha });
  const tsxCacheDir = env.MIXDOG_TEST_TSX_CACHE_DIR
    ? resolve(env.MIXDOG_TEST_TSX_CACHE_DIR)
    : defaultTsxCacheDir(mainCheckoutRoot);
  const gateEnv = { ...env, MIXDOG_TEST_TSX_CACHE_DIR: tsxCacheDir };

  const sourceDll = join(mainCheckoutRoot, NATIVE_DLL_REL);
  const dllStat = statFile(sourceDll);
  let latestNativeCommitTimeSec = null;
  try {
    const rawSec = gitRunner(['log', '-1', '--format=%ct', commitSha, '--', NATIVE_DIR_REL], repoRoot).trim();
    const parsed = Number(rawSec);
    if (Number.isFinite(parsed) && parsed > 0) latestNativeCommitTimeSec = parsed;
  } catch {
    latestNativeCommitTimeSec = null;
  }
  const dllDecision = decideNativeDllCopy({
    platform,
    dllExists: Boolean(dllStat),
    dllMtimeMs: dllStat?.mtimeMs ?? 0,
    latestNativeCommitTimeSec,
  });

  const gateArgs = ['scripts/gate-local.mjs'];
  if (testConcurrency) gateArgs.push(`--test-concurrency=${testConcurrency}`);

  if (dryRun) {
    log(`[gate:local:clean] dry-run for commit ${commitSha.slice(0, 7)} (${commitSha})`);
    log(`[gate:local:clean] worktree: ${targetWorktree}`);
    log(`[gate:local:clean] parallel npm ci: ${INSTALL_DIRS.join(', ')}`);
    log(`[gate:local:clean] native DLL copy: ${dllDecision.copy ? 'yes' : 'no'} (${dllDecision.reason})`);
    log(`[gate:local:clean] tsx cache: ${tsxCacheDir}`);
    log(`[gate:local:clean] gate command: node ${gateArgs.join(' ')}`);
    log(`[gate:local:clean] pass record: ${passFile ?? 'none'}`);
    return {
      ok: true,
      dryRun: true,
      commitSha,
      worktreePath: targetWorktree,
      tsxCacheDir,
      installDirs: [...INSTALL_DIRS],
      dllDecision,
      passFile,
    };
  }

  log(`[gate:local:clean] creating detached worktree at ${targetWorktree} for ${commitSha.slice(0, 7)}`);
  gitRunner(['worktree', 'add', '--detach', targetWorktree, commitSha], repoRoot);

  const activeChildren = new Set();
  let aborted = false;
  let teardownPromise = null;
  const teardown = () => {
    if (!teardownPromise) {
      teardownPromise = (async () => {
        await stopTrackedChildren(activeChildren, { platform, killTree });
        log(`[gate:local:clean] removing worktree ${targetWorktree}`);
        cleanup({ repoRoot, worktreePath: targetWorktree, gitRunner, log });
      })();
    }
    return teardownPromise;
  };
  const onSignal = (signal) => {
    if (aborted) return;
    aborted = true;
    const exitCode = signal === 'SIGINT' ? 130 : 143;
    void teardown().finally(() => onSignalExit(exitCode));
  };
  const onAbort = () => {
    if (aborted) return;
    aborted = true;
    void teardown();
  };
  process.once('SIGINT', onSignal);
  process.once('SIGTERM', onSignal);
  abortSignal?.addEventListener('abort', onAbort, { once: true });

  const spawnTracked = (command, args, options) =>
    defaultSpawnAsync(command, args, options, { activeChildren, platform });

  try {
    await runParallelInstalls(targetWorktree, {
      installDirs: INSTALL_DIRS,
      runInstall: runInstall ? (dir) => runInstall(dir, { activeChildren, spawnTracked }) : undefined,
      activeChildren,
      platform,
      log,
    });
    if (aborted) {
      return {
        ok: false,
        aborted: true,
        dryRun: false,
        commitSha,
        worktreePath: targetWorktree,
        installDirs: [...INSTALL_DIRS],
        dllDecision,
        passFile,
        exitCode: 130,
      };
    }

    if (dllDecision.copy) {
      const destDll = join(targetWorktree, NATIVE_DLL_REL);
      copyFile(sourceDll, destDll);
      log(`[gate:local:clean] copied ${NATIVE_DLL_REL} (${dllDecision.reason})`);
    } else {
      log(`[gate:local:clean] skipped ${NATIVE_DLL_REL} copy (${dllDecision.reason})`);
    }

    const gateResult = runGate
      ? await runGate({
          worktreePath: targetWorktree,
          gateArgs,
          env: gateEnv,
          tsxCacheDir,
          activeChildren,
          spawnTracked,
        })
      : await spawnTracked(process.execPath, gateArgs, {
          cwd: targetWorktree,
          env: gateEnv,
          stdio: 'inherit',
        });

    if (aborted) {
      return {
        ok: false,
        aborted: true,
        dryRun: false,
        commitSha,
        worktreePath: targetWorktree,
        installDirs: [...INSTALL_DIRS],
        dllDecision,
        passFile,
        exitCode: 130,
      };
    }

    const ok = gateResult.code === 0;
    const durationMs = Date.now() - startedAt;
    if (ok && passFile) {
      const passError = recordPass(passFile, commitSha, { durationMs });
      if (passError) {
        log(`[gate:local:clean] warning: pass not recorded (${passError.message})`);
      } else {
        log(`[gate:local:clean] recorded pass for ${commitSha.slice(0, 7)} in ${passFile}`);
      }
    }
    return {
      ok,
      dryRun: false,
      commitSha,
      worktreePath: targetWorktree,
      installDirs: [...INSTALL_DIRS],
      dllDecision,
      passFile,
      exitCode: gateResult.code,
    };
  } finally {
    process.off('SIGINT', onSignal);
    process.off('SIGTERM', onSignal);
    abortSignal?.removeEventListener('abort', onAbort);
    await teardown();
  }
}

function isFileEntry(entry) {
  if (!entry || entry === '-') return false;
  try {
    return import.meta.url === pathToFileURL(realpathSync(entry)).href;
  } catch {
    return false;
  }
}

if (import.meta.main ?? isFileEntry(process.argv[1])) {
  try {
    const options = parseArgs(process.argv.slice(2));
    const result = await runCleanLocalGate(options);
    process.exit(result.ok ? 0 : (result.exitCode ?? 1));
  } catch (error) {
    console.error(`[gate:local:clean] ${error.message}`);
    process.exit(1);
  }
}
