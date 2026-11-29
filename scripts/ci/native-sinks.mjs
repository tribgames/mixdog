// Whether a native release worker of Deploy will build or publish, answered by the worker's own planning script, read-only, as its
// workflow runs it: deploy.yml calls a worker, and runs the full gate it needs (coverage-gate), only when the answer is yes. Only an
// explicit "nothing to do" leaves a worker out; a failed plan fails the deploy.
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const script = (name) => fileURLToPath(new URL(`../${name}`, import.meta.url));

/** Runs a planning script in the current checkout and returns what it wrote to $GITHUB_OUTPUT. */
export function workerPlan(args, env) {
  const dir = mkdtempSync(join(tmpdir(), 'worker-plan-'));
  try {
    const output = join(dir, 'output');
    const result = spawnSync(process.execPath, args, {
      env: { ...process.env, ...env, GITHUB_OUTPUT: output },
      stdio: ['ignore', 'inherit', 'inherit'],
    });
    if (result.status !== 0)
      throw new Error(`${args.join(' ')} failed: ${result.error?.message ?? `exit status ${result.status}`}`);
    return Object.fromEntries(
      readFileSync(output, 'utf8')
        .split('\n')
        .filter(Boolean)
        .map((line) => [line.slice(0, line.indexOf('=')), line.slice(line.indexOf('=') + 1)])
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

/** build-runtime.yml `gate-content-hash` with deploy.yml `runtime`'s inputs: every mode but skip builds or publishes. */
export function runtimeWorkerRuns({ tag, sha, force }, plan = workerPlan) {
  const { mode } = plan([script('generate-runtime-manifest.mjs'), 'plan'], {
    RELEASE_TAG: tag,
    RELEASE_REF: sha,
    FORCE_REBUILD: String(force),
    REFRESH_MANIFEST: 'false',
  });
  return mode !== 'skip';
}

/** build-voice-runtime.yml `plan-immutable-release` with deploy.yml `voice`'s inputs: it builds a release or hands one's manifest on. */
export function voiceWorkerRuns(plan = workerPlan) {
  const { build_needed: build, sync_needed: sync } = plan([script('plan-voice-runtime-release.mjs')], { INPUT_TAG: '' });
  return build !== 'false' || sync !== 'false';
}
