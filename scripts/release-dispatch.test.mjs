import assert from 'node:assert/strict';
import test from 'node:test';

import { RECONCILE_STEP } from './ci/gate-proof.mjs';
import { evaluateReleaseGate, runReleaseDispatch } from './release-dispatch.mjs';

const SHA_BASE = '1111111111111111111111111111111111111111';
const SHA_LATER = '2222222222222222222222222222222222222222';

const makeRun = (overrides = {}) => ({
  id: 24819201,
  run_number: 512,
  head_sha: SHA_BASE,
  head_branch: 'main',
  event: 'push',
  status: 'completed',
  conclusion: 'success',
  created_at: '2026-12-07T06:00:00Z',
  html_url: 'https://github.com/tribgames/mixdog/actions/runs/24819201',
  ...overrides,
});

const fullGateJobs = (reconcileConclusion = 'success', completeConclusion = 'success') => [
  { id: 101, name: 'changes', status: 'completed', conclusion: 'success', steps: [] },
  { id: 102, name: 'core (windows-latest)', status: 'completed', conclusion: 'success', steps: [] },
  {
    id: 103,
    name: 'complete',
    status: 'completed',
    conclusion: completeConclusion,
    steps: [
      { name: 'Download evidence', status: 'completed', conclusion: 'success' },
      { name: RECONCILE_STEP, status: 'completed', conclusion: reconcileConclusion },
    ],
  },
];

test('evaluateReleaseGate dispatches only when the full push gate passed including complete reconciliation', () => {
  const run = makeRun();
  const passed = evaluateReleaseGate({
    targetSha: SHA_BASE,
    runs: [run],
    jobsByRunId: new Map([[run.id, fullGateJobs('success')]]),
  });
  assert.equal(passed.action, 'dispatch');
  assert.equal(passed.reason, 'gate_passed');

  // Succeeded workflow whose `complete` step skipped reconciliation must be refused (matches gate-proof.mjs).
  const skippedReconcile = evaluateReleaseGate({
    targetSha: SHA_BASE,
    runs: [run],
    jobsByRunId: new Map([[run.id, fullGateJobs('skipped')]]),
  });
  assert.equal(skippedReconcile.action, 'refuse');
  assert.equal(skippedReconcile.reason, 'complete_step_not_passed');
  assert.match(skippedReconcile.message, /Reconcile what the source defines/);

  // Missing `complete` job must be refused.
  const noComplete = evaluateReleaseGate({
    targetSha: SHA_BASE,
    runs: [run],
    jobsByRunId: new Map([[run.id, [{ id: 101, name: 'changes', status: 'completed', conclusion: 'success' }]]]),
  });
  assert.equal(noComplete.action, 'refuse');
  assert.equal(noComplete.reason, 'complete_step_not_passed');
  assert.match(noComplete.message, /no `complete` job ran/);

  // Pull request or workflow_call runs do not count as a push gate.
  const prOnly = evaluateReleaseGate({
    targetSha: SHA_BASE,
    runs: [makeRun({ event: 'pull_request' }), makeRun({ id: 24819202, event: 'workflow_call' })],
    jobsByRunId: new Map([
      [24819201, fullGateJobs('success')],
      [24819202, fullGateJobs('success')],
    ]),
  });
  assert.equal(prOnly.action, 'refuse');
  assert.equal(prOnly.reason, 'no_gate_run');

  // Failed push gate must be refused.
  const failed = evaluateReleaseGate({
    targetSha: SHA_BASE,
    runs: [makeRun({ conclusion: 'failure' })],
    jobsByRunId: new Map(),
  });
  assert.equal(failed.action, 'refuse');
  assert.equal(failed.reason, 'gate_failed');
  assert.match(failed.message, /ended with failure/);
});

test('runReleaseDispatch refuses if origin/main moves while waiting for the push gate', async () => {
  let lsRemoteCalls = 0;
  const gitRunner = (args) => {
    if (args[0] === 'remote') return 'https://github.com/tribgames/mixdog.git\n';
    if (args[0] === 'ls-remote') {
      lsRemoteCalls += 1;
      // Initial check sees SHA_BASE; poll after sleep sees SHA_LATER.
      return `${lsRemoteCalls <= 2 ? SHA_BASE : SHA_LATER}\trefs/heads/main\n`;
    }
    if (args[0] === 'show') return '1796575000\n';
    throw new Error(`unexpected git args: ${args.join(' ')}`);
  };
  const ghRunner = (args) => {
    if (args[1].includes('/runs')) {
      return JSON.stringify({ total_count: 1, workflow_runs: [makeRun({ status: 'in_progress', conclusion: null })] });
    }
    if (args[3]?.includes('/jobs?')) return JSON.stringify([{ total_count: 0, jobs: [] }]);
    throw new Error(`unexpected gh args: ${args.join(' ')}`);
  };

  const result = await runReleaseDispatch({
    bump: 'patch',
    dryRun: false,
    pollMs: 1,
    gitRunner,
    ghRunner,
    sleep: async () => {},
    passFile: null,
    log: () => {},
  });
  assert.equal(result.action, 'refuse');
  assert.equal(result.reason, 'remote_ref_moved');
  assert.match(result.message, /1111111.*2222222/);
});

test('runReleaseDispatch re-checks origin/<ref> immediately before dispatch and refuses if a push landed after gh api checks', async () => {
  let lsRemoteCalls = 0;
  let ghJobsChecked = false;
  const dispatchedCalls = [];
  const gitRunner = (args) => {
    if (args[0] === 'remote') return 'https://github.com/tribgames/mixdog.git\n';
    if (args[0] === 'ls-remote') {
      lsRemoteCalls += 1;
      // Push lands on origin/main only after gh api calls have already proven SHA_BASE.
      return `${ghJobsChecked ? SHA_LATER : SHA_BASE}\trefs/heads/main\n`;
    }
    if (args[0] === 'show') return '1796575000\n';
    throw new Error(`unexpected git args: ${args.join(' ')}`);
  };
  const ghRunner = (args) => {
    if (args[0] === 'workflow') {
      dispatchedCalls.push(args);
      return '';
    }
    if (args[1].includes('/runs')) return JSON.stringify({ total_count: 1, workflow_runs: [makeRun()] });
    if (args[3]?.includes('/jobs?')) {
      ghJobsChecked = true;
      return JSON.stringify([{ total_count: 3, jobs: fullGateJobs('success') }]);
    }
    throw new Error(`unexpected gh args: ${args.join(' ')}`);
  };

  const result = await runReleaseDispatch({
    bump: 'patch',
    dryRun: false,
    gitRunner,
    ghRunner,
    passFile: null,
    log: () => {},
  });

  assert.equal(lsRemoteCalls, 3);
  assert.equal(result.action, 'refuse');
  assert.equal(result.reason, 'remote_ref_moved');
  assert.equal(result.dispatched, false);
  assert.equal(dispatchedCalls.length, 0);
  assert.match(result.message, /1111111.*2222222.*before dispatch/);
});
