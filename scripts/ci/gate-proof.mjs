#!/usr/bin/env node
// Whether a release commit needs the full gate again: it does not when the commit it was stamped from already passed one.
//
// A deploy makes its release commit from a commit of the default branch (deploy.yml `prepare-app`): the version and the dated
// changelog heading. A push to the default branch that changes a shared input is the full gate of its commit (any other push
// runs the lanes its change selects and proves nothing here), so the lanes of the release commit would run the same sources a
// second time. A release's call of the gate names that commit (`base`); when both checks below hold the call runs only what is
// the release's own (the shipped programs), and otherwise the full gate, as a call without a base does. Nothing here fails the
// call: an answer of "no" is the full gate.
//
//   1. The release commit descends from the base and differs from it by the stamp alone: only the files the deploy commits, each
//      exactly what its writer makes of the base's copy (the version of the packages and of the lock entries those writers
//      move, the release's heading under Unreleased dated by the base commit, or the Unreleased notes of a resumed version folded
//      under its heading), no mode change, and `graph-manifest.json` exactly as graph-release.yml writes it for the published
//      `graph-vX.Y.Z` release: that tag names a commit of this release whose `native/mixdog-graph` is the release commit's, and
//      each sha256 is the digest GitHub records for that release's asset. Runtime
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
/** The step of `changes` that a full gate runs and a partial run skips. It proves nothing: it tells which one a run will be. */
export const FULL_STEP = 'This run is the full gate';

// The files deploy.yml's writers change: `native-commit` (the graph tool's version) and `prepare-app` (`npm version` of the three
// packages, scripts/set-core-version.mjs, the changelog stamp). Each changed file must be exactly what that writer makes of the
// base's copy (`expectedStamp`).
const APP_PACKAGES = ['package.json', 'apps/desktop/package.json', 'apps/relay/package.json'];
const APP_LOCKS = ['package-lock.json', 'apps/desktop/package-lock.json', 'apps/relay/package-lock.json'];
const CORE_MANIFEST = 'native/core/Cargo.toml';
const CORE_LOCK = 'native/core/Cargo.lock';
const GRAPH_CARGO = 'native/mixdog-graph/Cargo.toml';
const GRAPH_MIRROR = 'native/core/crates/mixdog-graph/Cargo.toml';
const GRAPH_LOCK = 'native/mixdog-graph/Cargo.lock';
const VERSIONED = new Set([
  ...APP_PACKAGES,
  ...APP_LOCKS,
  CORE_MANIFEST,
  CORE_LOCK,
  GRAPH_CARGO,
  GRAPH_MIRROR,
  GRAPH_LOCK,
]);
const GRAPH_MANIFEST = 'src/runtime/agent/orchestrator/tools/graph-manifest.json';
const STRICT = /^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$/;
const WORKSPACE_VERSION = /(\[workspace\.package\][\s\S]*?^\s*version\s*=\s*")([^"]+)(")/m;
const PACKAGE_VERSION = /(^version\s*=\s*")([^"]+)(")/m;
const LOCK_ENTRY = /(\[\[package\]\]\r?\nname = "([^"]+)"\r?\nversion = ")([^"]+)("\r?\n)(?!source = )/g;
const CHANGELOG = /^(?:CHANGELOG\.md|changelog\/[^/]+\.md)$/;
const GRAPH_SOURCE = 'native/mixdog-graph';
// The JSON writers are compared by value; their text may change on the version lines alone.
const JSON_VERSION_LINE = /^\s*"version": "\d+\.\d+\.\d+",?$/;

const jsonVersion = (text) => JSON.parse(text).version;
const tomlVersion = (text, pattern) => pattern.exec(text)?.[2];

/** A package.json or package-lock.json as `npm version <to> --no-git-tag-version` leaves it: the package's own version only. */
function stampJson(text, to, lock) {
  const value = JSON.parse(text);
  value.version = to;
  if (lock) {
    if (!value.packages?.['']) throw new Error('no root package entry');
    value.packages[''].version = to;
  }
  return value;
}

/** A Cargo.lock as the writers leave it: every workspace entry (no `source`) of the app's old version, and the graph tool's own. */
function stampLock(text, app, graph) {
  return text.replace(LOCK_ENTRY, (whole, head, name, version, tail) => {
    if (graph && name === 'mixdog-graph') return `${head}${graph.to}${tail}`;
    if (app && version === app.coreFrom) return `${head}${app.to}${tail}`;
    return whole;
  });
}

/**
 * The versions a stamp moves: the app's (`package.json` of each commit; the core's old one is its own workspace version, which
 * set-core-version.mjs replaces) and the graph tool's (its manifest). Either is absent when it does not change.
 */
function transitions(read, changed) {
  const app = { from: jsonVersion(read('base', 'package.json')), to: jsonVersion(read('head', 'package.json')) };
  app.coreFrom = tomlVersion(read('base', CORE_MANIFEST), WORKSPACE_VERSION);
  const graphChanged = [GRAPH_CARGO, GRAPH_MIRROR, GRAPH_LOCK].some((path) => changed.has(path));
  const graph = graphChanged
    ? {
        from: tomlVersion(read('base', GRAPH_CARGO), PACKAGE_VERSION),
        to: tomlVersion(read('head', GRAPH_CARGO), PACKAGE_VERSION),
      }
    : null;
  // The manifest names the graph tool's version of the release commit, bumped by this stamp or already pending at the base.
  const graphManifest = changed.has(GRAPH_MANIFEST) ? tomlVersion(read('head', GRAPH_CARGO), PACKAGE_VERSION) : null;
  return { app, graph, graphManifest };
}

/** deploy.yml prepare-app's changelog stamp: the release heading under Unreleased, or a resumed version's notes folded under it. */
function stampChangelog(text, version, date) {
  const versionHeading = `## v${version}`;
  const unreleasedPattern = /^## Unreleased[^\n]*\n([\s\S]*?)(?=^##\s)/m;
  const unreleasedBody = text.match(unreleasedPattern)?.[1].trim() || '';
  if (!text.includes(`\n${versionHeading}`))
    return text.replace(/^## Unreleased[^\n]*$/m, `## Unreleased\n\n## v${version} - ${date}`);
  if (!unreleasedBody) return text;
  const folded = text.replace(unreleasedPattern, '## Unreleased\n\n');
  const escaped = versionHeading.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return folded.replace(new RegExp(`^${escaped}[^\\n]*$`, 'm'), (heading) => `${heading}\n\n${unreleasedBody}`);
}

/**
 * graph-release.yml's manifest for the published release of `version`, from the base's: the same platforms and files, under
 * that release's tag, with the digests GitHub records for its assets. The release must be built from this release's graph
 * source: its tag names a commit of the release's chain whose `native/mixdog-graph` tree is the release commit's.
 */
function stampGraphManifest(base, version, { graphRelease, chain, tree }) {
  const tag = `graph-v${version}`;
  if (!graphRelease) throw new Error(`no published ${tag} release`);
  if (graphRelease.tag !== tag) throw new Error(`the release read is ${graphRelease.tag}, not ${tag}`);
  if (!chain.includes(graphRelease.commit))
    throw new Error(`${tag} names ${graphRelease.commit}, not a commit of this release`);
  if (tree(graphRelease.commit, GRAPH_SOURCE) !== tree('head', GRAPH_SOURCE))
    throw new Error(`${tag} was built from another ${GRAPH_SOURCE} than the release commit's`);
  const value = JSON.parse(base);
  const assets = Object.fromEntries(
    Object.entries(value.assets).map(([platform, { url }]) => {
      const file = url.slice(url.lastIndexOf('/') + 1);
      const sha256 = graphRelease.assets[file];
      if (!/^[0-9a-f]{64}$/.test(sha256 ?? '')) throw new Error(`${tag} records no digest for ${file}`);
      return [
        platform,
        { url: url.replace(/\/releases\/download\/[^/]+\/[^/]+$/, `/releases/download/${tag}/${file}`), sha256 },
      ];
    })
  );
  return `${JSON.stringify({ version, _comment: value._comment, assets }, null, 2)}\n`;
}

/** What the deploy's writer makes of the base's copy of `path`. */
function expectedStamp(path, base, { app, graph, graphManifest, date }, provenance) {
  if (APP_PACKAGES.includes(path) || APP_LOCKS.includes(path)) return stampJson(base, app.to, APP_LOCKS.includes(path));
  if (path === CORE_MANIFEST) return base.replace(WORKSPACE_VERSION, `$1${app.to}$3`);
  if (path === CORE_LOCK) return stampLock(base, app, graph);
  if (path === GRAPH_CARGO || path === GRAPH_MIRROR) return base.replace(PACKAGE_VERSION, `$1${graph?.to}$3`);
  if (path === GRAPH_LOCK) return stampLock(base, null, graph);
  if (path === GRAPH_MANIFEST) return stampGraphManifest(base, graphManifest, provenance);
  if (CHANGELOG.test(path)) return stampChangelog(base, app.to, date);
  throw new Error('no writer of the deploy stamps it');
}

/** Why a changed file is not the base's copy with the release stamp alone. */
function stampedContentProblems(changed, read, date, provenance) {
  const problems = [];
  let versions;
  try {
    versions = { ...transitions(read, changed), date };
  } catch (error) {
    return [`the stamped versions cannot be read: ${error.message}`];
  }
  const { app, graph } = versions;
  if (!STRICT.test(app.to ?? ''))
    problems.push(`package.json's version ${JSON.stringify(app.to)} is not a release version`);
  if (graph && !(STRICT.test(graph.to ?? '') && graph.to !== graph.from))
    problems.push(`the graph tool's version does not move to a release version (${graph.from} -> ${graph.to})`);
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date ?? ''))
    problems.push(`the base commit's date ${JSON.stringify(date)} is not a day`);
  for (const path of changed) {
    try {
      const expected = expectedStamp(path, read('base', path), versions, provenance);
      const actual = read('head', path);
      const same =
        typeof expected === 'string'
          ? actual === expected
          : JSON.stringify(JSON.parse(actual)) === JSON.stringify(expected);
      if (!same) problems.push(`${path} is not the base's copy with the release stamp alone`);
    } catch (error) {
      problems.push(`${path}: ${error.message}`);
    }
  }
  return problems;
}

/**
 * Why the difference between two commits is more than a release stamp; none when it is one.
 * @param {object} options
 * @param {string} options.nameStatus `git diff --name-status --no-renames <base> <head>`
 * @param {string} options.patch `git diff -U0 --text --no-renames --no-color <base> <head>` (`--text`: a file git takes for
 *   binary would otherwise show no lines to judge)
 * @param {(side: 'base' | 'head', path: string) => string} options.read a file of either commit
 * @param {string} options.date the base commit's UTC date (YYYY-MM-DD), which the changelog heading carries
 * @param {{ tag: string, commit: string, assets: Record<string, string> } | null} [options.graphRelease] the published
 *   `graph-v<version>` release the manifest names: the commit its tag names and the sha256 GitHub records for each asset
 * @param {string[]} [options.chain] the first-parent commits from the release commit back to the base, both included
 * @param {(commit: string, path: string) => string} [options.tree] the tree id of `path` at a commit (`head`: the release commit)
 */
export function stampProblems({ nameStatus, patch, read, date, graphRelease = null, chain = [], tree }) {
  const problems = [];
  const changed = new Set();
  for (const line of nameStatus.split(/\r?\n/).filter(Boolean)) {
    const [status, path] = line.split('\t');
    if (status !== 'M') problems.push(`${path} is ${status}, not a changed file`);
    else if (!VERSIONED.has(path) && path !== GRAPH_MANIFEST && !CHANGELOG.test(path))
      problems.push(`${path} is not a file the deploy stamps`);
    else changed.add(path);
  }
  if (changed.size) problems.push(...stampedContentProblems(changed, read, date, { graphRelease, chain, tree }));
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
    if (!hunk && /^(?:old|new|deleted file|new file) mode /.test(line))
      problems.push(`${path}: a file mode change (${line}) is not a stamp`);
    if (line.startsWith('@@')) hunk = true;
    if (path === null || !hunk || !/^[+-]/.test(line) || !(APP_PACKAGES.includes(path) || APP_LOCKS.includes(path)))
      continue;
    const text = line.slice(1);
    if (!JSON_VERSION_LINE.test(text)) problems.push(`${path}: ${JSON.stringify(text)} is not a stamp line`);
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

export async function api(path) {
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

/** The jobs of a run's latest attempt. */
export async function jobsOf(id) {
  const jobs = [];
  for (let page = 1; ; page += 1) {
    const { jobs: some } = await api(`/actions/runs/${id}/jobs?filter=latest&per_page=30&page=${page}`);
    jobs.push(...some);
    if (some.length < 30) return jobs;
  }
}

/** The passed full gate of `sha`, as its run's URL, or none. */
async function fullGateOf(sha) {
  const { workflow_runs: runs } = await api(`/actions/workflows/release-gate.yml/runs?head_sha=${sha}&per_page=100`);
  for (const run of runs.filter((entry) => entry.head_sha === sha)) {
    if (provesFull(run, await jobsOf(run.id))) return run.html_url;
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
    const lineage = git('rev-list', '--first-parent', '-n', '4', head).split('\n');
    if (!lineage.includes(base)) reason = `${head} is not ${base} with the deploy's commits on it`;
    else {
      const nameStatus = git('diff', '--name-status', '--no-renames', base, head);
      const read = (side, path) => git('show', `${side === 'base' ? base : head}:${path}`);
      let graphRelease = null;
      if (nameStatus.split(/\r?\n/).some((line) => line.split('\t')[1] === GRAPH_MANIFEST)) {
        const tag = `graph-v${tomlVersion(read('head', GRAPH_CARGO), PACKAGE_VERSION)}`;
        const release = await api(`/releases/tags/${tag}`);
        if (release.draft) throw new Error(`${tag} is not published`);
        graphRelease = {
          tag,
          commit: (await api(`/commits/${tag}`)).sha,
          assets: Object.fromEntries(
            release.assets.map((asset) => [asset.name, /^sha256:([0-9a-f]{64})$/.exec(asset.digest ?? '')?.[1]])
          ),
        };
      }
      const problems = stampProblems({
        nameStatus,
        patch: git('diff', '-U0', '--text', '--no-renames', '--no-color', base, head),
        read,
        // deploy.yml prepare-app dates the heading by the base commit, in UTC
        date: new Date(git('show', '-s', '--format=%cI', base).trim()).toISOString().slice(0, 10),
        graphRelease,
        chain: lineage.slice(0, lineage.indexOf(base) + 1),
        tree: (commit, path) => git('rev-parse', `${commit === 'head' ? head : commit}:${path}`).trim(),
      });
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
