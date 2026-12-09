#!/usr/bin/env node
// Whether a release commit needs the full gate again: it does not when the commit it was stamped from already passed one.
//
// A deploy makes its release commit from a commit of the default branch (deploy.yml `prepare-app`): the version and the dated
// changelog heading. A push to the default branch is the full gate of its
// commit, so the lanes of the release commit would run the same sources a second time. A release's call of the gate names that
// commit (`base`); when both checks below hold the call runs only what is the release's own (the shipped programs), and
// otherwise the full gate, as a call without a base does. Nothing here fails the call: an answer of "no" is the full gate.
//
//   1. The release commit descends from the base and differs from it by the stamp alone: only the files the deploy commits, and
//      in them only version lines, dated changelog headings, and (when `incremental-graph` just published `graph-vX.Y.Z` from
//      the already-gated `native/mixdog-graph` source) the version/url/sha256 pointer lines in `graph-manifest.json`. Runtime
//      manifests (`runtime-manifest.json`, `voice-runtime-manifest.json`) swap live runtime binaries tested by `core-pg` / voice
//      lanes and remain rejected so they still run the full gate.
//   2. A push's or a manual run of this workflow for exactly the base ended in success with the reconciliation step of `complete` passed. That
//      step runs in a full gate alone (a pull request's run and the run of a generated release commit skip it), and passes
//      only when every declared leg left its evidence for that commit.
//
// The gate runs the base's copy of this file, not the release commit's: the commit under proof does not supply its own verdict.
//
// Usage: BASE=<sha> HEAD=<sha> GH_TOKEN=<token> node gate-proof.mjs   (writes proven=true|false to $GITHUB_OUTPUT)
import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

/** The step of `complete` that only a full gate runs (release-gate.yml). */
export const RECONCILE_STEP = 'Reconcile what the source defines with what the lanes executed';

// The version files deploy.yml commits: `native-commit` (the graph tool's) and `prepare-app` (the app's).
const VERSIONED = new Set([
  'package.json',
  'package-lock.json',
  'apps/desktop/package.json',
  'apps/desktop/package-lock.json',
  'apps/relay/package.json',
  'apps/relay/package-lock.json',
  'native/core/Cargo.toml',
  'native/core/Cargo.lock',
  'native/mixdog-main-native/Cargo.lock',
  'native/mixdog-spawn/Cargo.lock',
  'native/mixdog-graph/Cargo.toml',
  'native/mixdog-graph/Cargo.lock',
  'native/core/crates/mixdog-graph/Cargo.toml',
]);
const GRAPH_MANIFEST = 'src/runtime/agent/orchestrator/tools/graph-manifest.json';
const CHANGELOG = /^(?:CHANGELOG\.md|changelog\/[^/]+\.md)$/;
// A manifest's version line may carry a comment, which compiles to nothing.
const VERSION_LINE = /^(?:\s*"version": "\d+\.\d+\.\d+",?|version = "\d+\.\d+\.\d+"(?: #.*)?)$/;
const CHANGELOG_LINE = /^(?:|## Unreleased|## v\d+\.\d+\.\d+ - \d{4}-\d{2}-\d{2})$/;
// Only the version and per-platform immutable release URL/sha256 pointers written by graph-release.yml:
// platform keys, comments, and non-release URLs remain rejected, and release.yml's validate job still downloads and
// verifies every asset against this manifest.
const GRAPH_MANIFEST_LINE =
  /^(?:\s*"version": "\d+\.\d+\.\d+",|\s*"url": "https:\/\/github\.com\/tribgames\/mixdog\/releases\/download\/graph-v\d+\.\d+\.\d+\/mixdog-graph-(?:(?:darwin|linux)-(?:arm64|x64)|win32-(?:arm64|x64)\.exe)",|\s*"sha256": "[0-9a-f]{64}")$/;

/**
 * Why the difference between two commits is more than a release stamp; none when it is one.
 * @param {string} nameStatus `git diff --name-status --no-renames <base> <head>`
 * @param {string} patch `git diff -U0 --text --no-renames --no-color <base> <head>` (`--text`: a file git takes for binary
 *   would otherwise show no lines to judge)
 */
export function stampProblems(nameStatus, patch) {
  const problems = [];
  for (const line of nameStatus.split(/\r?\n/).filter(Boolean)) {
    const [status, path] = line.split('\t');
    if (status !== 'M') problems.push(`${path} is ${status}, not a changed file`);
    else if (!VERSIONED.has(path) && path !== GRAPH_MANIFEST && !CHANGELOG.test(path))
      problems.push(`${path} is not a file the deploy stamps`);
  }
  let path = null;
  let hunk = false;
  for (const raw of patch.split('\n')) {
    const line = raw.replace(/\r$/, '');
    if (line.startsWith('diff --git ')) {
      const header = /^diff --git a\/(.+) b\/\1$/.exec(line);
      if (!header) problems.push(`a difference between two paths: ${line}`);
      path = header?.[1] ?? null;
      hunk = false;
      continue;
    }
    if (line.startsWith('@@')) hunk = true;
    if (path === null || !hunk || !/^[+-]/.test(line)) continue;
    const text = line.slice(1);
    const allowed = CHANGELOG.test(path)
      ? CHANGELOG_LINE
      : path === GRAPH_MANIFEST
        ? GRAPH_MANIFEST_LINE
        : VERSION_LINE;
    if (!allowed.test(text)) problems.push(`${path}: ${JSON.stringify(text)} is not a stamp line`);
  }
  return problems;
}

/** Whether `run` (a workflow run of the API) with its latest `jobs` is a passed full gate. */
export function provesFull(run, jobs) {
  if (run.status !== 'completed' || run.conclusion !== 'success') return false;
  if (run.event !== 'push' && run.event !== 'workflow_dispatch') return false;
  const complete = jobs.filter((job) => job.name === 'complete');
  return (
    complete.length === 1 &&
    complete[0].conclusion === 'success' &&
    (complete[0].steps ?? []).some((step) => step.name === RECONCILE_STEP && step.conclusion === 'success')
  );
}

async function api(path) {
  const response = await fetch(`https://api.github.com/repos/${process.env.GITHUB_REPOSITORY}${path}`, {
    headers: {
      Accept: 'application/vnd.github+json',
      Authorization: `Bearer ${process.env.GH_TOKEN}`,
      'X-GitHub-Api-Version': '2022-11-28',
    },
  });
  if (!response.ok) throw new Error(`${path}: HTTP ${response.status}`);
  return response.json();
}

/** The passed full gate of `sha`, as its run's URL, or none. */
async function fullGateOf(sha) {
  const { workflow_runs: runs } = await api(`/actions/workflows/release-gate.yml/runs?head_sha=${sha}&per_page=100`);
  for (const run of runs.filter((entry) => entry.head_sha === sha)) {
    const jobs = [];
    for (let page = 1; ; page += 1) {
      const { jobs: some } = await api(`/actions/runs/${run.id}/jobs?filter=latest&per_page=30&page=${page}`);
      jobs.push(...some);
      if (some.length < 30) break;
    }
    if (provesFull(run, jobs)) return run.html_url;
  }
  return null;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { BASE: base, HEAD: head, GITHUB_OUTPUT: output } = process.env;
  const git = (...args) => execFileSync('git', args, { encoding: 'utf8', maxBuffer: 1 << 28 });
  let reason;
  try {
    if (!/^[0-9a-f]{40}$/.test(base ?? '') || !/^[0-9a-f]{40}$/.test(head ?? ''))
      throw new Error('BASE and HEAD are commit SHAs');
    // The release commit is the base, or one or two commits on it (the native commit, the app commit).
    git('fetch', '--no-tags', '--depth=4', 'origin', head);
    if (git('rev-parse', 'HEAD').trim() !== head) throw new Error(`the checkout is not ${head}`);
    if (!git('rev-list', '--first-parent', '-n', '4', head).split('\n').includes(base))
      reason = `${head} is not ${base} with the deploy's commits on it`;
    else {
      const problems = stampProblems(
        git('diff', '--name-status', '--no-renames', base, head),
        git('diff', '-U0', '--text', '--no-renames', '--no-color', base, head)
      );
      if (problems.length)
        reason = `the release commit differs from ${base} by more than the stamp:\n  ${problems.join('\n  ')}`;
      else {
        const run = await fullGateOf(base);
        if (run)
          console.log(
            `[gate-proof] ${base} passed the full gate (${run}) and ${head} is that commit with the release stamp`
          );
        else reason = `no run of the full gate passed for ${base}`;
      }
    }
  } catch (error) {
    reason = `the proof could not be read: ${error.message}`;
  }
  if (reason) console.log(`[gate-proof] the full gate runs: ${reason}`);
  if (output) appendFileSync(output, `proven=${reason ? 'false' : 'true'}\n`);
}
