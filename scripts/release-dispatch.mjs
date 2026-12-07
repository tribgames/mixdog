#!/usr/bin/env node
// Dispatches deploy.yml only after the Release Gate push run for origin/<ref>'s
// current commit has completed with its full `complete` reconciliation step
// passed, and no newer push gate for a later commit is running.
//
// Usage:
//   node scripts/release-dispatch.mjs <patch|minor|major> [--native=auto|force|skip] [--ref=main] [--dry-run] [--no-wait]
import { execFileSync } from 'node:child_process';
import { realpathSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { RECONCILE_STEP, provesFull } from './ci/gate-proof.mjs';
import { findGatePass, gatePassFilePath, resolveGitCommonDir } from './lib/gate-pass-record.mjs';
import { gh } from './release-guard.mjs';

export const WORKFLOW_FILE = 'release-gate.yml';
export const DEPLOY_WORKFLOW_FILE = 'deploy.yml';
export const DEFAULT_POLL_MS = 15_000;

const VALID_BUMPS = new Set(['patch', 'minor', 'major']);
const VALID_NATIVE = new Set(['auto', 'force', 'skip']);
const SHA_RE = /^[0-9a-f]{40}$/;

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');

export function parseArgs(argv) {
  let bump = null;
  let native = 'auto';
  let ref = 'main';
  let dryRun = false;
  let wait = true;
  let pollMs = DEFAULT_POLL_MS;
  let repo = null;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--dry-run') {
      dryRun = true;
    } else if (arg === '--no-wait') {
      wait = false;
    } else if (arg === '--wait') {
      wait = true;
    } else if (arg.startsWith('--bump=')) {
      bump = arg.slice('--bump='.length);
    } else if (arg === '--bump' && argv[i + 1]) {
      bump = argv[++i];
    } else if (arg.startsWith('--native=')) {
      native = arg.slice('--native='.length);
    } else if (arg === '--native' && argv[i + 1]) {
      native = argv[++i];
    } else if (arg.startsWith('--ref=')) {
      ref = arg.slice('--ref='.length);
    } else if (arg === '--ref' && argv[i + 1]) {
      ref = argv[++i];
    } else if (arg.startsWith('--repo=')) {
      repo = arg.slice('--repo='.length);
    } else if (arg === '--repo' && argv[i + 1]) {
      repo = argv[++i];
    } else if (arg.startsWith('--poll-ms=')) {
      pollMs = Number(arg.slice('--poll-ms='.length));
    } else if (arg === '--poll-ms' && argv[i + 1]) {
      pollMs = Number(argv[++i]);
    } else if (!arg.startsWith('-') && !bump) {
      bump = arg;
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }

  if (!VALID_BUMPS.has(bump)) {
    throw new Error(`bump must be one of patch, minor, major (got ${JSON.stringify(bump)})`);
  }
  if (!VALID_NATIVE.has(native)) {
    throw new Error(`--native must be one of auto, force, skip (got ${JSON.stringify(native)})`);
  }
  if (!Number.isFinite(pollMs) || pollMs < 0) {
    throw new Error(`--poll-ms must be a non-negative number (got ${pollMs})`);
  }
  return { bump, native, ref, dryRun, wait, pollMs, repo };
}

export function parseGithubRepo(remoteUrl) {
  const match = /github\.com[:/]([^/\s]+\/[^/\s]+?)(?:\.git)?\/?$/i.exec((remoteUrl ?? '').trim());
  return match ? match[1] : null;
}

export function parseRunsResponse(payload) {
  if (Array.isArray(payload)) {
    return payload.flatMap((page) => (Array.isArray(page?.workflow_runs) ? page.workflow_runs : []));
  }
  return Array.isArray(payload?.workflow_runs) ? payload.workflow_runs : [];
}

export function parseJobsResponse(payload) {
  if (Array.isArray(payload)) {
    return payload.flatMap((page) => (Array.isArray(page?.jobs) ? page.jobs : []));
  }
  return Array.isArray(payload?.jobs) ? payload.jobs : [];
}

export function compareRunOrder(a, b) {
  const timeA = Date.parse(a?.created_at ?? '') || 0;
  const timeB = Date.parse(b?.created_at ?? '') || 0;
  if (timeA !== timeB) return timeA - timeB;
  const numA = Number(a?.run_number ?? 0);
  const numB = Number(b?.run_number ?? 0);
  if (numA !== numB) return numA - numB;
  return Number(a?.id ?? 0) - Number(b?.id ?? 0);
}

function shortSha(sha) {
  return String(sha ?? '').slice(0, 7);
}

function summarizeJobs(jobs) {
  if (!Array.isArray(jobs) || jobs.length === 0) return null;
  const completed = jobs.filter((job) => job.status === 'completed').length;
  const inProgress = jobs.filter((job) => job.status === 'in_progress').map((job) => job.name);
  const queued = jobs
    .filter((job) => job.status !== 'completed' && job.status !== 'in_progress')
    .map((job) => job.name);
  return { total: jobs.length, completed, inProgress, queued };
}

function completeStepFailureDetail(jobs) {
  const completeJobs = (jobs ?? []).filter((job) => job.name === 'complete');
  if (completeJobs.length === 0) return 'no `complete` job ran';
  if (completeJobs.length > 1) return `found ${completeJobs.length} \`complete\` jobs instead of 1`;
  const [complete] = completeJobs;
  if (complete.conclusion !== 'success') {
    return `\`complete\` job ended with ${complete.conclusion ?? complete.status ?? 'unknown'}`;
  }
  const reconcile = (complete.steps ?? []).find((step) => step.name === RECONCILE_STEP);
  if (!reconcile) return `\`complete\` job did not run step "${RECONCILE_STEP}"`;
  return `\`complete\` step "${RECONCILE_STEP}" ended with ${reconcile.conclusion ?? reconcile.status ?? 'unknown'}`;
}

function getJobsForRun(jobsByRunId, runId) {
  if (!jobsByRunId) return undefined;
  if (jobsByRunId instanceof Map) return jobsByRunId.get(runId);
  return jobsByRunId[runId] ?? jobsByRunId[String(runId)];
}

/**
 * Decides whether Deploy can be dispatched, must wait, or must be refused.
 * Uses `provesFull` from `scripts/ci/gate-proof.mjs` so local gating matches CI's proof rule.
 */
export function evaluateReleaseGate({
  targetSha,
  branch = 'main',
  runs = [],
  jobsByRunId = new Map(),
  targetCommitMs = null,
}) {
  if (!SHA_RE.test(targetSha ?? '')) {
    return {
      action: 'refuse',
      reason: 'invalid_sha',
      message: `Could not resolve a 40-character commit SHA for origin/${branch} (got ${JSON.stringify(targetSha)}).`,
    };
  }

  const deduped = [...new Map(runs.map((run) => [run.id, run])).values()];
  const targetRuns = deduped
    .filter((run) => run.head_sha === targetSha && (run.event === 'push' || run.event === 'workflow_dispatch'))
    .sort((a, b) => compareRunOrder(b, a));
  const latestTargetRun = targetRuns[0] ?? null;

  // Refuse whenever a newer push gate for a later commit on the release branch is running.
  const newerRunningPush = deduped
    .filter((run) => {
      if (run.event !== 'push' || run.status === 'completed' || run.head_sha === targetSha) return false;
      if (run.head_branch && run.head_branch !== branch) return false;
      if (latestTargetRun) return compareRunOrder(run, latestTargetRun) > 0;
      if (targetCommitMs != null && run.created_at) return Date.parse(run.created_at) >= targetCommitMs;
      return true;
    })
    .sort((a, b) => compareRunOrder(b, a))[0];

  if (newerRunningPush) {
    return {
      action: 'refuse',
      reason: 'newer_push_gate_running',
      run: newerRunningPush,
      targetSha,
      message: `Refusing to dispatch Deploy: a newer push gate (#${newerRunningPush.id}, ${newerRunningPush.status}) is already running for later commit ${shortSha(newerRunningPush.head_sha)} (${newerRunningPush.html_url ?? 'no URL'}), while target origin/${branch} is ${shortSha(targetSha)}.`,
    };
  }

  // Prefer a completed run that already satisfies gate-proof.mjs.
  for (const run of targetRuns) {
    if (run.status !== 'completed' || run.conclusion !== 'success') continue;
    const jobs = getJobsForRun(jobsByRunId, run.id) ?? [];
    if (provesFull(run, jobs)) {
      return {
        action: 'dispatch',
        reason: 'gate_passed',
        run,
        targetSha,
        message: `Release Gate run #${run.id} (${run.event}) passed for ${shortSha(targetSha)} including complete/${RECONCILE_STEP} (${run.html_url ?? 'no URL'}).`,
      };
    }
  }

  // Wait if a push (or manual full) gate for targetSha is still running.
  const activeTargetRuns = targetRuns.filter((run) => run.status !== 'completed');
  if (activeTargetRuns.length > 0) {
    const activeRun = activeTargetRuns.find((run) => run.event === 'push') ?? activeTargetRuns[0];
    const jobSummary = summarizeJobs(getJobsForRun(jobsByRunId, activeRun.id));
    return {
      action: 'wait',
      reason: 'gate_running',
      run: activeRun,
      targetSha,
      jobSummary,
      message: formatWaitStatus({ run: activeRun, targetSha, jobSummary }),
    };
  }

  if (targetRuns.length === 0) {
    return {
      action: 'refuse',
      reason: 'no_gate_run',
      targetSha,
      message: `Refusing to dispatch Deploy: no Release Gate push run found for origin/${branch} commit ${shortSha(targetSha)}.`,
    };
  }

  if (latestTargetRun.conclusion === 'success') {
    const detail = completeStepFailureDetail(getJobsForRun(jobsByRunId, latestTargetRun.id));
    return {
      action: 'refuse',
      reason: 'complete_step_not_passed',
      run: latestTargetRun,
      targetSha,
      detail,
      message: `Refusing to dispatch Deploy: Release Gate run #${latestTargetRun.id} for ${shortSha(targetSha)} succeeded, but ${detail} (${latestTargetRun.html_url ?? 'no URL'}).`,
    };
  }

  return {
    action: 'refuse',
    reason: 'gate_failed',
    run: latestTargetRun,
    targetSha,
    message: `Refusing to dispatch Deploy: Release Gate run #${latestTargetRun.id} (${latestTargetRun.event}) for ${shortSha(targetSha)} ended with ${latestTargetRun.conclusion ?? latestTargetRun.status} (${latestTargetRun.html_url ?? 'no URL'}).`,
  };
}

export function formatWaitStatus({ run, targetSha, jobSummary }) {
  const base = `Waiting for Release Gate run #${run.id} (${run.event}, ${run.status}) on ${shortSha(targetSha)} (${run.html_url ?? 'no URL'})`;
  if (!jobSummary) return base;
  const parts = [`${jobSummary.completed}/${jobSummary.total} jobs completed`];
  if (jobSummary.inProgress.length > 0) {
    const shown = jobSummary.inProgress.slice(0, 5).join(', ');
    const more = jobSummary.inProgress.length > 5 ? ` (+${jobSummary.inProgress.length - 5} more)` : '';
    parts.push(`running: ${shown}${more}`);
  }
  if (jobSummary.queued.length > 0) {
    parts.push(`${jobSummary.queued.length} queued`);
  }
  return `${base} — ${parts.join('; ')}`;
}

export function buildDeployCommand({ ref = 'main', bump, native = 'auto' }) {
  return ['workflow', 'run', DEPLOY_WORKFLOW_FILE, '--ref', ref, '-f', `bump=${bump}`, '-f', `native=${native}`];
}

function defaultGit(args, cwd) {
  return execFileSync('git', args, {
    cwd,
    encoding: 'utf8',
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
}

function resolveRemoteBranchSha(gitRunner, cwd, ref) {
  const output = gitRunner(['ls-remote', 'origin', `refs/heads/${ref}`], cwd).trim();
  const sha = output.split(/\s+/)[0] ?? '';
  if (!SHA_RE.test(sha)) {
    throw new Error(`could not resolve origin/${ref} from git ls-remote (got ${JSON.stringify(output)})`);
  }
  return sha;
}

function resolveCommitTimestampMs(gitRunner, cwd, sha) {
  try {
    const raw = gitRunner(['show', '-s', '--format=%ct', sha], cwd).trim();
    const sec = Number(raw);
    return Number.isFinite(sec) && sec > 0 ? sec * 1000 : null;
  } catch {
    return null;
  }
}

function resolveRepo(gitRunner, ghRunner, cwd, explicitRepo) {
  if (explicitRepo) return explicitRepo;
  try {
    const parsed = parseGithubRepo(gitRunner(['remote', 'get-url', 'origin'], cwd));
    if (parsed) return parsed;
  } catch {
    // Fall back to gh repo view.
  }
  const viewed = ghRunner(['repo', 'view', '--json', 'nameWithOwner', '--jq', '.nameWithOwner']).trim();
  if (!viewed) throw new Error('could not determine GitHub repository (pass --repo owner/name)');
  return viewed;
}

function fetchRuns(ghRunner, repo, branch, targetSha) {
  const branchRuns = parseRunsResponse(
    JSON.parse(
      ghRunner([
        'api',
        `repos/${repo}/actions/workflows/${WORKFLOW_FILE}/runs?branch=${encodeURIComponent(branch)}&per_page=30`,
      ])
    )
  );
  if (branchRuns.some((run) => run.head_sha === targetSha)) return branchRuns;
  const shaRuns = parseRunsResponse(
    JSON.parse(
      ghRunner([
        'api',
        `repos/${repo}/actions/workflows/${WORKFLOW_FILE}/runs?head_sha=${encodeURIComponent(targetSha)}&per_page=20`,
      ])
    )
  );
  return [...branchRuns, ...shaRuns];
}

function fetchJobs(ghRunner, repo, runId) {
  return parseJobsResponse(
    JSON.parse(
      ghRunner(['api', '--paginate', '--slurp', `repos/${repo}/actions/runs/${runId}/jobs?filter=latest&per_page=100`])
    )
  );
}

const defaultSleep = (ms) => new Promise((resolvePromise) => setTimeout(resolvePromise, ms));

export async function runReleaseDispatch({
  bump,
  native = 'auto',
  ref = 'main',
  dryRun = false,
  wait = true,
  pollMs = DEFAULT_POLL_MS,
  repo: explicitRepo = null,
  cwd = root,
  gitRunner = defaultGit,
  ghRunner = gh,
  sleep = defaultSleep,
  passFile = undefined,
  log = console.log,
}) {
  const repo = resolveRepo(gitRunner, ghRunner, cwd, explicitRepo);
  const initialSha = resolveRemoteBranchSha(gitRunner, cwd, ref);
  const targetCommitMs = resolveCommitTimestampMs(gitRunner, cwd, initialSha);

  const resolvedPassFile = passFile === undefined ? gatePassFilePath(resolveGitCommonDir(cwd)) : passFile;
  const localPass = findGatePass(resolvedPassFile, initialSha);
  if (localPass) {
    const durationNote = localPass.durationMs != null ? ` in ${(localPass.durationMs / 1000).toFixed(1)}s` : '';
    log(
      `[release] local gate: recorded pass for ${shortSha(initialSha)} at ${localPass.passedAt}${durationNote} (informational)`
    );
  } else {
    log(`[release] local gate: no recorded pass for ${shortSha(initialSha)} (informational; not required)`);
  }

  let lastWaitLine = null;
  for (;;) {
    const liveSha = resolveRemoteBranchSha(gitRunner, cwd, ref);
    if (liveSha !== initialSha) {
      const moved = {
        action: 'refuse',
        reason: 'remote_ref_moved',
        targetSha: initialSha,
        currentSha: liveSha,
        localPass,
        message: `Refusing to dispatch Deploy: origin/${ref} moved from ${shortSha(initialSha)} to ${shortSha(liveSha)} while checking Release Gate.`,
      };
      log(`[release] ${moved.message}`);
      return moved;
    }

    const runs = fetchRuns(ghRunner, repo, ref, initialSha);
    const jobsByRunId = new Map();
    for (const run of runs) {
      if (run.head_sha !== initialSha) continue;
      if (run.event !== 'push' && run.event !== 'workflow_dispatch') continue;
      if (run.status === 'completed' && run.conclusion === 'success') {
        jobsByRunId.set(run.id, fetchJobs(ghRunner, repo, run.id));
      } else if (run.status !== 'completed') {
        jobsByRunId.set(run.id, fetchJobs(ghRunner, repo, run.id));
      }
    }

    const decision = evaluateReleaseGate({
      targetSha: initialSha,
      branch: ref,
      runs,
      jobsByRunId,
      targetCommitMs,
    });

    if (decision.action === 'wait') {
      if (decision.message !== lastWaitLine) {
        log(`[release] ${decision.message}`);
        lastWaitLine = decision.message;
      }
      if (dryRun || !wait) {
        const suffix = dryRun ? 'dry-run does not wait or dispatch' : '--no-wait set';
        log(`[release] ${suffix}`);
        return { ...decision, localPass, dispatched: false };
      }
      await sleep(pollMs);
      continue;
    }

    log(`[release] ${decision.message}`);
    if (decision.action !== 'dispatch') {
      return { ...decision, localPass, dispatched: false };
    }

    // Re-check origin/<ref> immediately before dispatching: deploy.yml takes only a branch ref, not a pinned SHA,
    // so any push that landed during the gh api calls must abort dispatch.
    const liveShaBeforeDispatch = resolveRemoteBranchSha(gitRunner, cwd, ref);
    if (liveShaBeforeDispatch !== initialSha) {
      const moved = {
        action: 'refuse',
        reason: 'remote_ref_moved',
        targetSha: initialSha,
        currentSha: liveShaBeforeDispatch,
        localPass,
        dispatched: false,
        message: `Refusing to dispatch Deploy: origin/${ref} moved from ${shortSha(initialSha)} to ${shortSha(liveShaBeforeDispatch)} before dispatch.`,
      };
      log(`[release] ${moved.message}`);
      return moved;
    }

    const deployArgs = buildDeployCommand({ ref, bump, native });
    if (dryRun) {
      log(`[release] dry-run: would run gh ${deployArgs.join(' ')}`);
      return { ...decision, localPass, dispatched: false, deployArgs };
    }

    log(`[release] dispatching: gh ${deployArgs.join(' ')}`);
    ghRunner(deployArgs);
    return { ...decision, localPass, dispatched: true, deployArgs };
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
    const result = await runReleaseDispatch(options);
    process.exit(result.action === 'dispatch' ? 0 : 1);
  } catch (error) {
    console.error(`[release] ${error.message}`);
    process.exit(1);
  }
}
