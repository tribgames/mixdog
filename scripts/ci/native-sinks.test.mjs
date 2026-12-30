import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { runtimeWorkerRuns, voiceWorkerRuns, workerPlan } from './native-sinks.mjs';

const SHA = 'a'.repeat(40);

test('the runtime worker is called when its plan builds or recovers, not when it keeps the shipped runtime, and a forced deploy asks it to rebuild', () => {
  const asked = [];
  const planner = (mode) => (args, env) => {
    asked.push(env);
    return { tag: 'runtime-v0.4.1', mode, has_builds: String(mode === 'build'), refresh_commit: '' };
  };
  const tag = 'runtime-v0.4.1';
  assert.equal(runtimeWorkerRuns({ tag, sha: SHA, force: false }, planner('skip')), false);
  assert.equal(runtimeWorkerRuns({ tag, sha: SHA, force: false }, planner('build')), true);
  assert.equal(runtimeWorkerRuns({ tag, sha: SHA, force: false }, planner('recover')), true);
  assert.equal(runtimeWorkerRuns({ tag, sha: SHA, force: true }, planner('build')), true);
  // deploy.yml `runtime` passes force_rebuild: inputs.native == 'force' and refresh_manifest: false
  assert.deepEqual(asked.at(-1), {
    RELEASE_TAG: tag,
    RELEASE_REF: SHA,
    FORCE_REBUILD: 'true',
    REFRESH_MANIFEST: 'false',
  });
  assert.equal(asked[0].FORCE_REBUILD, 'false');
});

test('the voice runtime worker is called when its plan builds a release or hands a published manifest on, and only then', () => {
  const planner = (build, sync) => () => ({ tag: 'voice-runtime-v1.10.2', build_needed: build, sync_needed: sync });
  assert.equal(voiceWorkerRuns(planner('false', 'false')), false);
  assert.equal(voiceWorkerRuns(planner('true', 'true')), true);
  assert.equal(voiceWorkerRuns(planner('false', 'true')), true);
  // a plan that does not say there is nothing to do is not read as nothing to do
  assert.equal(
    voiceWorkerRuns(() => ({})),
    true
  );
});

test("a worker's plan is read from what it writes to GITHUB_OUTPUT, and a failed plan fails instead of reading as nothing to do", () => {
  const dir = mkdtempSync(join(tmpdir(), 'native-sinks-'));
  try {
    const writes = join(dir, 'writes.mjs');
    writeFileSync(
      writes,
      'import { appendFileSync } from \'node:fs\';\nappendFileSync(process.env.GITHUB_OUTPUT, `mode=${process.env.MODE}\\nmatrix=[{"k":"a=b"}]\\n`);\n'
    );
    assert.deepEqual(workerPlan([writes], { MODE: 'skip' }), { mode: 'skip', matrix: '[{"k":"a=b"}]' });
    const fails = join(dir, 'fails.mjs');
    writeFileSync(
      fails,
      "import { appendFileSync } from 'node:fs';\nappendFileSync(process.env.GITHUB_OUTPUT, 'mode=skip\\n');\nprocess.exitCode = 1;\n"
    );
    assert.throws(() => workerPlan([fails], {}), /failed: exit status 1/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
