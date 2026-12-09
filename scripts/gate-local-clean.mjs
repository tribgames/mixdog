#!/usr/bin/env node
// End-to-end clean-worktree runner for the local pre-release gate:
//   1. Prunes stale .mixdog-gate-worktree-* worktrees whose owner PID is dead.
//   2. Skips the worktree and full suite (unless --force) when the commit already
//      passed locally or in CI Release Gate, or when only docs/changelog files
//      changed since a commit that passed (running fast pre-checks on the commit).
//   3. Otherwise creates a detached git worktree beside the repo root (never under %TEMP%),
//      runs `npm ci` in root, apps/desktop, and packages/protocol-client in parallel,
//      copies native/mixdog-main-native/target/release/mixdog_main_native.dll from
//      the main checkout when native/mixdog-main-native has no commit newer than it,
//      runs scripts/gate-local.mjs, records a pass beside .git/mixdog-gate-timings.json,
//      and removes the worktree on completion, failure, or signal.
//
// Usage:
//   node scripts/gate-local-clean.mjs [<commit>] [--test-concurrency=<N>] [--worktree-dir=<path>] [--dry-run] [--force]
import { execFileSync, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { copyFileSync, existsSync, lstatSync, mkdirSync, readdirSync, realpathSync, statSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { checkLocaleText, LOCALES, splitChangelog } from './check-changelog-locales.mjs';
import { scan as scanMachinePaths } from './check-machine-paths.mjs';
import { provesFull } from './ci/gate-proof.mjs';
import { gatePassFilePath, readGatePasses, recordGatePass, resolveGitCommonDir } from './lib/gate-pass-record.mjs';
import { removeTempDirSync } from './lib/stale-temp.mjs';
import { gh } from './release-guard.mjs';

export const INSTALL_DIRS = Object.freeze(['.', 'apps/desktop', 'packages/protocol-client']);
export const NATIVE_DIR_REL = 'native/mixdog-main-native';
export const NATIVE_DLL_REL = join('native', 'mixdog-main-native', 'target', 'release', 'mixdog_main_native.dll');
export const WORKTREE_PREFIX = '.mixdog-gate-worktree-';

const SHA_RE = /^[0-9a-f]{40}$/;
const GATE_WORKTREE_NAME_RE = /^\.mixdog-gate-worktree-(?:[0-9a-f]{4,40}|head)-(\d+)-[0-9a-f]+$/;
const CHANGELOG_LOCALE_RE = /^changelog\/[^/]+\.md$/;
const DOCS_PATH_RE = /^docs\//;
const repoDefaultRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');

export function parseArgs(argv) {
  let commit = 'HEAD';
  let commitExplicit = false;
  let worktreeDir = null;
  let testConcurrency = null;
  let dryRun = false;
  let force = false;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--dry-run') {
      dryRun = true;
    } else if (arg === '--force') {
      force = true;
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

  return { commit, worktreeDir, testConcurrency, dryRun, force };
}

export function parseGateWorktreeName(name) {
  const match = GATE_WORKTREE_NAME_RE.exec(String(name ?? ''));
  if (!match) return null;
  const pid = Number(match[1]);
  return Number.isSafeInteger(pid) && pid > 0 ? { pid } : null;
}

export function isProcessAlive(pid) {
  if (!Number.isSafeInteger(pid) || pid <= 0) return false;
  if (pid === process.pid) return true;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    // Only ESRCH proves no process holds this PID; EPERM means it exists under another owner.
    return error?.code !== 'ESRCH';
  }
}

export function parseWorktreeListPorcelain(output) {
  const paths = [];
  for (const line of String(output ?? '').split(/\r?\n/)) {
    if (line.startsWith('worktree ')) {
      const wtPath = line.slice('worktree '.length).trim();
      if (wtPath) paths.push(wtPath);
    }
  }
  return paths;
}

export function isGateNoOpPath(filePath) {
  const normalized = String(filePath ?? '')
    .replace(/\\/g, '/')
    .replace(/^\.\//, '');
  return normalized === 'CHANGELOG.md' || CHANGELOG_LOCALE_RE.test(normalized) || DOCS_PATH_RE.test(normalized);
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
  let removed = true;
  if (existsSync(worktreePath)) {
    removed = removeTempDirSync(worktreePath);
  }
  try {
    gitRunner(['worktree', 'prune'], repoRoot);
  } catch {
    // Non-fatal: the directory itself has been removed.
  }
  return removed && !existsSync(worktreePath);
}

export function pruneStaleGateWorktrees({
  repoRoot,
  mainCheckoutRoot,
  currentWorktreePath = null,
  platform = process.platform,
  gitRunner = defaultGit,
  isPidAlive = isProcessAlive,
  listDir = (dir) => readdirSync(dir),
  lstatPath = (target) => lstatSync(target),
  cleanup = cleanupWorktree,
  log = console.log,
}) {
  const parentDir = dirname(resolve(mainCheckoutRoot));
  const keyOf = (target) => (platform === 'win32' ? resolve(target).toLowerCase() : resolve(target));
  const parentKey = keyOf(parentDir);
  const currentKey = currentWorktreePath ? keyOf(currentWorktreePath) : null;
  const candidates = new Map();

  try {
    const porcelain = gitRunner(['worktree', 'list', '--porcelain'], repoRoot);
    for (const wtPath of parseWorktreeListPorcelain(porcelain)) {
      const resolved = resolve(wtPath);
      if (keyOf(dirname(resolved)) !== parentKey) continue;
      const parsed = parseGateWorktreeName(basename(resolved));
      if (!parsed) continue;
      const key = keyOf(resolved);
      if (key === currentKey) continue;
      candidates.set(key, { path: resolved, pid: parsed.pid });
    }
  } catch {
    // Still scan sibling directories directly when git worktree list is unavailable.
  }

  let entries = [];
  try {
    entries = listDir(parentDir);
  } catch {
    entries = [];
  }
  for (const name of entries) {
    const parsed = parseGateWorktreeName(name);
    if (!parsed) continue;
    const fullPath = join(parentDir, name);
    const key = keyOf(fullPath);
    if (key === currentKey || candidates.has(key)) continue;
    try {
      // Never follow a symlink or remove a plain file that merely matches the prefix.
      if (!lstatPath(fullPath).isDirectory()) continue;
    } catch {
      continue;
    }
    candidates.set(key, { path: fullPath, pid: parsed.pid });
  }

  const removed = [];
  const failed = [];
  const kept = [];
  for (const candidate of candidates.values()) {
    if (isPidAlive(candidate.pid)) {
      kept.push(candidate);
      continue;
    }
    log(`[gate:local:clean] pruning stale worktree ${candidate.path} (owner pid ${candidate.pid} is not running)`);
    let cleaned = false;
    try {
      cleaned = cleanup({ repoRoot, worktreePath: candidate.path, gitRunner, log }) !== false;
    } catch (error) {
      log(`[gate:local:clean] warning: failed to remove stale worktree ${candidate.path}: ${error.message}`);
      failed.push(candidate);
      continue;
    }
    if (!cleaned || existsSync(candidate.path)) {
      log(`[gate:local:clean] warning: failed to remove stale worktree ${candidate.path} (still present on disk)`);
      failed.push(candidate);
      continue;
    }
    removed.push(candidate);
  }
  return { removed, failed, kept };
}

function parseGithubRepo(remoteUrl) {
  const match = /github\.com[:/]([^/\s]+\/[^/\s]+?)(?:\.git)?\/?$/i.exec(String(remoteUrl ?? '').trim());
  return match ? match[1] : null;
}

function parseJsonPages(raw, key) {
  const payload = JSON.parse(raw);
  if (Array.isArray(payload)) {
    return payload.flatMap((page) => (Array.isArray(page?.[key]) ? page[key] : []));
  }
  return Array.isArray(payload?.[key]) ? payload[key] : [];
}

export function checkCiFullGatePassed({ commitSha, repoRoot, gitRunner = defaultGit, ghRunner = gh }) {
  if (!SHA_RE.test(commitSha ?? '')) return null;
  let repo = null;
  try {
    repo = parseGithubRepo(gitRunner(['remote', 'get-url', 'origin'], repoRoot));
  } catch {
    return null;
  }
  if (!repo) return null;
  try {
    // Unpushed local commits cannot have a GitHub Actions Release Gate run.
    const remoteBranches = gitRunner(['branch', '-r', '--contains', commitSha], repoRoot).trim();
    if (!remoteBranches) return null;
  } catch {
    return null;
  }
  try {
    const runs = parseJsonPages(
      ghRunner([
        'api',
        `repos/${repo}/actions/workflows/release-gate.yml/runs?head_sha=${encodeURIComponent(commitSha)}&per_page=20`,
      ]),
      'workflow_runs'
    );
    for (const run of runs) {
      if (run.head_sha !== commitSha) continue;
      if (run.status !== 'completed' || run.conclusion !== 'success') continue;
      if (run.event !== 'push' && run.event !== 'workflow_dispatch') continue;
      const jobs = parseJsonPages(
        ghRunner([
          'api',
          '--paginate',
          '--slurp',
          `repos/${repo}/actions/runs/${run.id}/jobs?filter=latest&per_page=100`,
        ]),
        'jobs'
      );
      if (provesFull(run, jobs)) {
        return { source: 'ci', runId: run.id, htmlUrl: run.html_url ?? null };
      }
    }
  } catch {
    // Offline, missing gh, or API error: fall back to running the local gate.
  }
  return null;
}

function checkReleasedChangelogParse(englishText) {
  const { sections } = splitChangelog(englishText);
  const releases = sections.flatMap(({ heading, body }) => {
    const match = /^(v\d\S*)(?:\s+-\s+(\S+))?$/.exec(heading);
    const trimmedBody = body.trim();
    return match && trimmedBody ? [{ version: match[1], date: match[2] ?? '', body: trimmedBody }] : [];
  });
  if (releases.length === 0) {
    return ['CHANGELOG.md: no dated release sections found'];
  }
  if (!/^\d{4}-\d{2}-\d{2}$/.test(releases[0].date)) {
    return [
      `CHANGELOG.md: latest release ${releases[0].version} has invalid date ${JSON.stringify(releases[0].date)}`,
    ];
  }
  return [];
}

export function checkCommitFastPreChecks({
  commitSha,
  changedPaths = [],
  existingChangedPaths = changedPaths,
  repoRoot,
  gitRunner = defaultGit,
  readBlob = undefined,
}) {
  const readBytes =
    readBlob ??
    ((relPath) => {
      if (gitRunner === defaultGit) {
        return execFileSync('git', ['show', `${commitSha}:${relPath}`], {
          cwd: repoRoot,
          windowsHide: true,
          maxBuffer: 1 << 28,
          stdio: ['ignore', 'pipe', 'pipe'],
        });
      }
      const out = gitRunner(['show', `${commitSha}:${relPath}`], repoRoot);
      return Buffer.isBuffer(out) ? out : Buffer.from(String(out), 'utf8');
    });

  if (existingChangedPaths.length > 0) {
    const hits = scanMachinePaths(existingChangedPaths, readBytes);
    if (hits.length > 0) {
      const detail = hits
        .slice(0, 5)
        .map((hit) => (hit.unreadable ? `${hit.file}: unreadable (${hit.unreadable})` : `${hit.file}:${hit.line}`))
        .join(', ');
      return {
        ok: false,
        reason: 'machine_paths',
        message: `${hits.length} developer-machine path(s) or unreadable file(s): ${detail}`,
      };
    }
  }

  const touchesChangelog = changedPaths.some((filePath) => {
    const normalized = String(filePath ?? '')
      .replace(/\\/g, '/')
      .replace(/^\.\//, '');
    return normalized === 'CHANGELOG.md' || CHANGELOG_LOCALE_RE.test(normalized);
  });
  if (touchesChangelog) {
    let englishText;
    try {
      englishText = Buffer.from(readBytes('CHANGELOG.md')).toString('utf8');
    } catch (error) {
      return {
        ok: false,
        reason: 'changelog_locales',
        message: `CHANGELOG.md: unreadable (${error.message})`,
      };
    }
    const problems = [...checkReleasedChangelogParse(englishText)];
    for (const language of LOCALES) {
      const file = `changelog/${language}.md`;
      let localeText;
      try {
        localeText = Buffer.from(readBytes(file)).toString('utf8');
      } catch {
        problems.push(`${file}: file is missing`);
        continue;
      }
      for (const problem of checkLocaleText(englishText, localeText, { includeUnreleased: false })) {
        problems.push(`${file}: ${problem}`);
      }
    }
    if (problems.length > 0) {
      return {
        ok: false,
        reason: 'changelog_locales',
        message: problems.join('\n'),
      };
    }
  }

  return { ok: true };
}

export function decideGateSkip({
  commitSha,
  force = false,
  passFile = null,
  repoRoot,
  gitRunner = defaultGit,
  readPasses = readGatePasses,
  checkCiPass = null,
  maxAncestors = 10,
}) {
  if (force) {
    return { skip: false, reason: 'forced', changedPaths: [], existingChangedPaths: [], needsFastPreChecks: false };
  }
  const localPasses = passFile ? readPasses(passFile) : {};
  if (localPasses[commitSha]) {
    return {
      skip: true,
      reason: 'already_passed_local',
      baseSha: commitSha,
      changedPaths: [],
      existingChangedPaths: [],
      needsFastPreChecks: false,
      pass: localPasses[commitSha],
    };
  }
  const ciExact = checkCiPass ? checkCiPass(commitSha) : null;
  if (ciExact) {
    return {
      skip: true,
      reason: 'already_passed_ci',
      baseSha: commitSha,
      changedPaths: [],
      existingChangedPaths: [],
      needsFastPreChecks: false,
      ciRun: ciExact,
    };
  }

  let ancestors = [];
  try {
    ancestors = gitRunner(['rev-list', '--first-parent', '-n', String(maxAncestors + 1), commitSha], repoRoot)
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => SHA_RE.test(line));
  } catch {
    ancestors = [];
  }

  if (ancestors[0] === commitSha && ancestors.length > 1) {
    const docsOnlyCandidates = [];
    const listDiff = (baseSha, extraArgs = []) =>
      gitRunner(['diff', '--no-renames', ...extraArgs, '--name-only', baseSha, commitSha], repoRoot)
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean);

    for (let i = 1; i < ancestors.length; i += 1) {
      const ancestor = ancestors[i];
      let changedPaths;
      try {
        changedPaths = listDiff(ancestor);
      } catch {
        break;
      }
      if (!changedPaths.every(isGateNoOpPath)) break;
      if (localPasses[ancestor]) {
        let existingChangedPaths = changedPaths;
        try {
          existingChangedPaths = listDiff(ancestor, ['--diff-filter=d']);
        } catch {
          // Fall back to changedPaths when --diff-filter=d is unavailable.
        }
        return {
          skip: true,
          reason: 'docs_only_since_local_pass',
          baseSha: ancestor,
          changedPaths,
          existingChangedPaths,
          needsFastPreChecks: true,
          pass: localPasses[ancestor],
        };
      }
      docsOnlyCandidates.push({ ancestor, changedPaths });
    }

    if (checkCiPass) {
      for (const { ancestor, changedPaths } of docsOnlyCandidates) {
        const ciRun = checkCiPass(ancestor);
        if (!ciRun) continue;
        let existingChangedPaths = changedPaths;
        try {
          existingChangedPaths = listDiff(ancestor, ['--diff-filter=d']);
        } catch {
          // Fall back to changedPaths when --diff-filter=d is unavailable.
        }
        return {
          skip: true,
          reason: 'docs_only_since_ci_pass',
          baseSha: ancestor,
          changedPaths,
          existingChangedPaths,
          needsFastPreChecks: true,
          ciRun,
        };
      }
    }
  }

  return { skip: false, reason: 'run_full', changedPaths: [], existingChangedPaths: [], needsFastPreChecks: false };
}

function formatSkipReason(commitSha, skipDecision) {
  const short = commitSha.slice(0, 7);
  const baseShort = skipDecision.baseSha ? skipDecision.baseSha.slice(0, 7) : short;
  const count = skipDecision.changedPaths.length;
  switch (skipDecision.reason) {
    case 'already_passed_local':
      return `${short} already has a recorded local gate pass (${skipDecision.pass?.passedAt ?? 'recorded'})`;
    case 'already_passed_ci':
      return `${short} already passed CI Release Gate #${skipDecision.ciRun?.runId ?? '?'}`;
    case 'docs_only_since_local_pass':
      return `${short} changes only ${count} docs/changelog file(s) since locally passed ${baseShort}`;
    case 'docs_only_since_ci_pass':
      return `${short} changes only ${count} docs/changelog file(s) since CI Release Gate passed ${baseShort} (#${skipDecision.ciRun?.runId ?? '?'})`;
    default:
      return skipDecision.reason;
  }
}

export async function runCleanLocalGate({
  commit = 'HEAD',
  worktreeDir = null,
  testConcurrency = null,
  dryRun = false,
  force = false,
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
  readPasses = readGatePasses,
  checkCiPass = undefined,
  runFastPreChecks = checkCommitFastPreChecks,
  isPidAlive = isProcessAlive,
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
  const resolvedCheckCiPass =
    checkCiPass === undefined
      ? (sha) => checkCiFullGatePassed({ commitSha: sha, repoRoot, gitRunner })
      : checkCiPass;

  const skipDecision = decideGateSkip({
    commitSha,
    force,
    passFile,
    repoRoot,
    gitRunner,
    readPasses,
    checkCiPass: resolvedCheckCiPass,
  });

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
    let preCheck = null;
    if (skipDecision.skip && skipDecision.needsFastPreChecks) {
      preCheck = runFastPreChecks({
        commitSha,
        changedPaths: skipDecision.changedPaths,
        existingChangedPaths: skipDecision.existingChangedPaths,
        repoRoot,
        gitRunner,
      });
    }
    log(`[gate:local:clean] dry-run for commit ${commitSha.slice(0, 7)} (${commitSha})`);
    if (skipDecision.skip && preCheck && !preCheck.ok) {
      log(`[gate:local:clean] decision: fail fast pre-check (${preCheck.reason}): ${preCheck.message}`);
    } else if (skipDecision.skip) {
      log(
        `[gate:local:clean] decision: skip full suite (${formatSkipReason(commitSha, skipDecision)}${preCheck ? '; fast pre-checks passed' : ''}; pass --force to rerun)`
      );
    } else {
      log(`[gate:local:clean] decision: run full suite${force ? ' (--force)' : ''}`);
    }
    log(`[gate:local:clean] worktree: ${targetWorktree}`);
    log(`[gate:local:clean] parallel npm ci: ${INSTALL_DIRS.join(', ')}`);
    log(`[gate:local:clean] native DLL copy: ${dllDecision.copy ? 'yes' : 'no'} (${dllDecision.reason})`);
    log(`[gate:local:clean] tsx cache: ${tsxCacheDir}`);
    log(`[gate:local:clean] gate command: node ${gateArgs.join(' ')}`);
    log(`[gate:local:clean] pass record: ${passFile ?? 'none'}`);
    const ok = !(preCheck && !preCheck.ok);
    return {
      ok,
      dryRun: true,
      commitSha,
      worktreePath: targetWorktree,
      tsxCacheDir,
      installDirs: [...INSTALL_DIRS],
      dllDecision,
      passFile,
      skipDecision,
      ...(preCheck ? { preCheck } : {}),
      ...(ok ? {} : { exitCode: 1 }),
    };
  }

  const pruned = pruneStaleGateWorktrees({
    repoRoot,
    mainCheckoutRoot,
    currentWorktreePath: targetWorktree,
    platform,
    gitRunner,
    isPidAlive,
    cleanup,
    log,
  });

  if (skipDecision.skip) {
    if (skipDecision.needsFastPreChecks) {
      const preCheck = runFastPreChecks({
        commitSha,
        changedPaths: skipDecision.changedPaths,
        existingChangedPaths: skipDecision.existingChangedPaths,
        repoRoot,
        gitRunner,
      });
      if (!preCheck.ok) {
        log(`[gate:local:clean] fast pre-check failed (${preCheck.reason}): ${preCheck.message}`);
        return {
          ok: false,
          skipped: false,
          dryRun: false,
          commitSha,
          worktreePath: null,
          installDirs: [...INSTALL_DIRS],
          dllDecision,
          passFile,
          skipDecision,
          preCheck,
          pruned,
          exitCode: 1,
        };
      }
    }
    log(
      `[gate:local:clean] skipped full suite: ${formatSkipReason(commitSha, skipDecision)}${skipDecision.needsFastPreChecks ? ' (fast pre-checks passed)' : ''}; pass --force to rerun`
    );
    return {
      ok: true,
      skipped: true,
      skipReason: skipDecision.reason,
      dryRun: false,
      commitSha,
      worktreePath: null,
      installDirs: [...INSTALL_DIRS],
      dllDecision,
      passFile,
      skipDecision,
      pruned,
      exitCode: 0,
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
    const exitCode = signal === 'SIGINT' ? 130 : signal === 'SIGHUP' ? 129 : 143;
    void teardown().finally(() => onSignalExit(exitCode));
  };
  const onAbort = () => {
    if (aborted) return;
    aborted = true;
    void teardown();
  };
  const signals = platform === 'win32' ? ['SIGINT', 'SIGTERM', 'SIGBREAK'] : ['SIGINT', 'SIGTERM', 'SIGHUP'];
  for (const sig of signals) process.once(sig, onSignal);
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
        skipDecision,
        pruned,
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
        skipDecision,
        pruned,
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
      skipDecision,
      pruned,
      exitCode: gateResult.code,
    };
  } finally {
    for (const sig of signals) process.off(sig, onSignal);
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
