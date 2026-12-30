#!/usr/bin/env node
// The last commit of main that is proven green, which a push selects its checks from (release-gate.yml, step `green`): every file
// that differs from it is changed, so what was red, skipped or cancelled since runs again. A commit is green when
//
//   - a push's run of the gate for it ended in success, having itself selected from a green commit (GREEN_STEP: the runs that
//     selected from the push before them have no such step and prove nothing); or
//   - a push's or a manual run for it is a passed full gate (gate-proof.mjs provesFull); or
//   - it is the commit of the latest app release: release.yml `push-release-refs` moves main to it, and makes its tag, only after
//     the release's own call of the gate.
//
// A commit that HEAD does not descend from (a force push took it off main) is no start. With `--full` only the last two count, for
// daily-gate.yml. Without a start, or when GitHub does not answer, the base is empty: more runs, never less.
//
// Usage: GH_TOKEN=<token> GITHUB_SHA=<HEAD> node last-green.mjs [--full]   (writes base=<sha or nothing> to $GITHUB_OUTPUT)
import { appendFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

import { api, jobsOf, provesFull } from './gate-proof.mjs';

/** The step of `changes` of a push that selected from a green commit, or everything. */
export const GREEN_STEP = 'Everything since the last green commit is selected';

/** Whether `run` proves its commit for every check a push runs. */
export function provesPush(run, jobs) {
  if (provesFull(run, jobs)) return true;
  return (
    run.event === 'push' &&
    run.status === 'completed' &&
    run.conclusion === 'success' &&
    jobs.some(
      (job) =>
        job.name === 'changes' &&
        (job.steps ?? []).some((step) => step.name === GREEN_STEP && step.conclusion === 'success')
    )
  );
}

/**
 * The SHA of the last green commit, or '' without one that `head` is or descends from.
 * @param {object} options
 * @param {string} options.head the commit that is selected for
 * @param {object[]} options.runs the gate's runs of main, the newest first
 * @param {(id: number) => Promise<object[]>} options.jobs the jobs of a run
 * @param {string} options.release the commit of the latest app release, or ''
 * @param {(from: string, to: string) => Promise<boolean>} options.follows whether `to` descends from `from`
 * @param {boolean} [options.full] count full gates alone
 */
export async function lastGreen({ head, runs, jobs, release, follows, full = false }) {
  const proves = full ? provesFull : provesPush;
  let base = release;
  for (const run of runs) {
    if (run.conclusion !== 'success' || !proves(run, await jobs(run.id))) continue;
    if (!release || !(await follows(run.head_sha, release))) base = run.head_sha;
    break;
  }
  return base && (base === head || (await follows(base, head))) ? base : '';
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  let base = '';
  try {
    const { workflow_runs: runs } = await api(
      '/actions/workflows/release-gate.yml/runs?branch=main&status=success&per_page=100'
    );
    const { tag_name: tag } = await api('/releases/latest');
    base = await lastGreen({
      head: process.env.GITHUB_SHA,
      runs,
      jobs: jobsOf,
      release: /^v\d+\.\d+\.\d+$/.test(tag) ? (await api(`/commits/${tag}`)).sha : '',
      follows: async (from, to) => (await api(`/compare/${from}...${to}?per_page=1`)).status === 'ahead',
      full: process.argv.includes('--full'),
    });
    console.log(`[last-green] ${base || 'no green commit that this one descends from'}`);
  } catch (error) {
    console.log(`[last-green] the proof could not be read: ${error.message}`);
  }
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, `base=${base}\n`);
}
