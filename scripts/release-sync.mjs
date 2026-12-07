#!/usr/bin/env node
// Fast-forwards the current branch to its upstream ONLY when:
//   1. HEAD is on a branch with an upstream and no git operation is in progress.
//   2. The branch is strictly behind its upstream (0 ahead, >=1 behind).
//   3. Every incoming commit is authored by the release bot (github-actions[bot]).
//   4. None of the files touched by the incoming commits have local modifications.
// Otherwise explains why and leaves the repository untouched.
//
// Usage:
//   node scripts/release-sync.mjs [--dry-run] [--no-fetch]
import { execFileSync } from 'node:child_process';
import { existsSync, realpathSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const RELEASE_BOT_NAME = 'github-actions[bot]';
export const RELEASE_BOT_EMAIL = '41898282+github-actions[bot]@users.noreply.github.com';

const SHA_RE = /^[0-9a-f]{40}$/;
const repoDefaultRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..');

export function parseArgs(argv) {
  let dryRun = false;
  let fetch = true;
  for (const arg of argv) {
    if (arg === '--dry-run') dryRun = true;
    else if (arg === '--no-fetch') fetch = false;
    else if (arg === '--fetch') fetch = true;
    else throw new Error(`unknown argument: ${arg}`);
  }
  return { dryRun, fetch };
}

export function isReleaseBotCommit(commit) {
  return commit?.authorName === RELEASE_BOT_NAME && commit?.authorEmail === RELEASE_BOT_EMAIL;
}

function normalizePath(filePath) {
  return String(filePath ?? '')
    .replace(/\\/g, '/')
    .replace(/^\.\//, '')
    .replace(/\/+$/, '');
}

export function parseBehindCommits(logOutput) {
  if (!logOutput) return [];
  return logOutput
    .split('\x1e')
    .map((record) => record.replace(/^\r?\n/, '').trimEnd())
    .filter(Boolean)
    .map((record) => {
      const [sha, authorName, authorEmail, subject = ''] = record.split('\x1f');
      return {
        sha: (sha ?? '').trim(),
        authorName: authorName ?? '',
        authorEmail: authorEmail ?? '',
        subject,
      };
    });
}

export function parsePorcelainStatusZ(statusOutput) {
  if (!statusOutput) return [];
  const tokens = statusOutput.split('\0');
  const paths = new Set();
  for (let i = 0; i < tokens.length; i += 1) {
    const entry = tokens[i];
    if (!entry || entry.length < 4) continue;
    const x = entry[0];
    const y = entry[1];
    const filePath = normalizePath(entry.slice(3));
    if (filePath) paths.add(filePath);
    if (x === 'R' || x === 'C' || y === 'R' || y === 'C') {
      const origPath = normalizePath(tokens[++i] ?? '');
      if (origPath) paths.add(origPath);
    }
  }
  return [...paths].sort();
}

export function parseNameOnlyZ(diffOutput) {
  if (!diffOutput) return [];
  return [
    ...new Set(
      diffOutput
        .split('\0')
        .map((entry) => normalizePath(entry))
        .filter(Boolean)
    ),
  ].sort();
}

function shortSha(sha) {
  return String(sha ?? '').slice(0, 7);
}

/**
 * Pure decision function for safe release-bot fast-forwarding.
 */
export function evaluateReleaseSync({
  branch,
  upstream,
  upstreamSha = null,
  inProgressOperation = null,
  aheadCount = 0,
  behindCommits = [],
  incomingFiles = [],
  localModifiedFiles = [],
}) {
  if (!branch) {
    return {
      action: 'refuse',
      reason: 'detached_head',
      message: 'HEAD is detached; refusing to fast-forward.',
    };
  }
  if (!upstream) {
    return {
      action: 'refuse',
      reason: 'no_upstream',
      message: `Branch ${branch} has no upstream configured; refusing to fast-forward.`,
    };
  }
  if (inProgressOperation) {
    return {
      action: 'refuse',
      reason: 'operation_in_progress',
      operation: inProgressOperation,
      message: `A git ${inProgressOperation} is in progress; refusing to fast-forward.`,
    };
  }
  if (aheadCount > 0 && behindCommits.length === 0) {
    return {
      action: 'noop',
      reason: 'ahead_only',
      message: `Branch ${branch} is ${aheadCount} commit(s) ahead of ${upstream} and 0 behind; nothing to fast-forward.`,
    };
  }
  if (aheadCount > 0 && behindCommits.length > 0) {
    return {
      action: 'refuse',
      reason: 'diverged',
      aheadCount,
      behindCount: behindCommits.length,
      message: `Branch ${branch} has diverged from ${upstream} (${aheadCount} ahead, ${behindCommits.length} behind); refusing to fast-forward.`,
    };
  }
  if (behindCommits.length === 0) {
    return {
      action: 'noop',
      reason: 'up_to_date',
      message: `Branch ${branch} is already up to date with ${upstream}.`,
    };
  }

  const nonBotCommits = behindCommits.filter((commit) => !isReleaseBotCommit(commit));
  if (nonBotCommits.length > 0) {
    const summary = nonBotCommits
      .map((c) => `${shortSha(c.sha)} (${c.authorName} <${c.authorEmail}>: ${c.subject})`)
      .join(', ');
    return {
      action: 'refuse',
      reason: 'non_bot_commits',
      nonBotCommits,
      message: `Refusing to fast-forward ${branch} to ${upstream}: ${nonBotCommits.length} incoming commit(s) are not authored by ${RELEASE_BOT_NAME} <${RELEASE_BOT_EMAIL}>: ${summary}.`,
    };
  }

  const localSet = new Set(localModifiedFiles.map(normalizePath).filter(Boolean));
  const normalizedIncoming = incomingFiles.map(normalizePath).filter(Boolean);
  const overlappingFiles = normalizedIncoming.filter((file) => localSet.has(file)).sort();
  if (overlappingFiles.length > 0) {
    return {
      action: 'refuse',
      reason: 'local_modifications_overlap',
      overlappingFiles,
      message: `Refusing to fast-forward ${branch} to ${upstream}: incoming release commit(s) touch file(s) with local modifications: ${overlappingFiles.join(', ')}.`,
    };
  }

  const commitSummary = behindCommits.map((c) => `${shortSha(c.sha)} ${c.subject}`).join('; ');
  const targetSha = upstreamSha ?? behindCommits[0]?.sha ?? null;
  return {
    action: 'fast_forward',
    reason: 'bot_commits_only',
    branch,
    upstream,
    targetSha,
    behindCommits,
    incomingFiles: normalizedIncoming,
    message: `Fast-forwarding ${branch} to ${upstream}${targetSha ? ` (${shortSha(targetSha)})` : ''} (${behindCommits.length} release-bot commit(s): ${commitSummary}; ${normalizedIncoming.length} file(s) touched, 0 local overlaps).`,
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

function tryGit(gitRunner, args, cwd) {
  try {
    return { ok: true, stdout: gitRunner(args, cwd) };
  } catch (error) {
    return { ok: false, error };
  }
}

export function detectInProgressOperation(gitDir) {
  if (!gitDir) return null;
  if (existsSync(join(gitDir, 'MERGE_HEAD'))) return 'merge';
  if (
    existsSync(join(gitDir, 'REBASE_HEAD')) ||
    existsSync(join(gitDir, 'rebase-merge')) ||
    existsSync(join(gitDir, 'rebase-apply'))
  ) {
    return 'rebase';
  }
  if (existsSync(join(gitDir, 'CHERRY_PICK_HEAD'))) return 'cherry-pick';
  if (existsSync(join(gitDir, 'REVERT_HEAD'))) return 'revert';
  return null;
}

export function runReleaseSync({
  dryRun = false,
  fetch = true,
  cwd = repoDefaultRoot,
  gitRunner = defaultGit,
  log = console.log,
} = {}) {
  const branchRes = tryGit(gitRunner, ['symbolic-ref', '--quiet', '--short', 'HEAD'], cwd);
  const branch = branchRes.ok ? branchRes.stdout.trim() || null : null;

  const upstreamRes = branch
    ? tryGit(gitRunner, ['rev-parse', '--abbrev-ref', '--symbolic-full-name', '@{upstream}'], cwd)
    : { ok: false };
  const upstream = upstreamRes.ok ? upstreamRes.stdout.trim() || null : null;

  const gitDirRes = tryGit(gitRunner, ['rev-parse', '--path-format=absolute', '--git-dir'], cwd);
  const gitDir = gitDirRes.ok ? gitDirRes.stdout.trim() : null;
  const inProgressOperation = detectInProgressOperation(gitDir);

  if (branch && upstream && !inProgressOperation && fetch) {
    const remote = upstream.includes('/') ? upstream.slice(0, upstream.indexOf('/')) : 'origin';
    gitRunner(['fetch', '--quiet', remote], cwd);
  }

  let upstreamSha = null;
  let aheadCount = 0;
  let behindCommits = [];
  let incomingFiles = [];
  let localModifiedFiles = [];

  if (branch && upstream && !inProgressOperation) {
    upstreamSha = gitRunner(['rev-parse', '--verify', `${upstream}^{commit}`], cwd).trim();
    if (!SHA_RE.test(upstreamSha)) {
      throw new Error(`could not resolve upstream commit for ${upstream} (got ${JSON.stringify(upstreamSha)})`);
    }
    aheadCount = Number(gitRunner(['rev-list', '--count', `${upstreamSha}..HEAD`], cwd).trim()) || 0;
    const logOutput = gitRunner(['log', '--format=%H%x1f%an%x1f%ae%x1f%s%x1e', `HEAD..${upstreamSha}`], cwd);
    behindCommits = parseBehindCommits(logOutput);
    if (behindCommits.length > 0) {
      incomingFiles = parseNameOnlyZ(gitRunner(['diff', '--name-only', '-z', `HEAD..${upstreamSha}`], cwd));
      localModifiedFiles = parsePorcelainStatusZ(gitRunner(['status', '--porcelain=v1', '-z', '-uall'], cwd));
    }
  }

  const decision = evaluateReleaseSync({
    branch,
    upstream,
    upstreamSha,
    inProgressOperation,
    aheadCount,
    behindCommits,
    incomingFiles,
    localModifiedFiles,
  });

  if (decision.action !== 'fast_forward') {
    log(`[release:sync] ${decision.message}`);
    return { ...decision, fastForwarded: false };
  }

  if (dryRun) {
    log(`[release:sync] dry-run: ${decision.message}`);
    return { ...decision, fastForwarded: false, dryRun: true };
  }

  log(`[release:sync] ${decision.message}`);
  gitRunner(['merge', '--ff-only', decision.targetSha], cwd);
  return { ...decision, fastForwarded: true };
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
    const result = runReleaseSync(options);
    process.exit(result.action === 'refuse' ? 1 : 0);
  } catch (error) {
    console.error(`[release:sync] ${error.message}`);
    process.exit(1);
  }
}
