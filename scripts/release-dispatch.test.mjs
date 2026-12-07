import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { RECONCILE_STEP } from './ci/gate-proof.mjs';
import { gatePassFilePath, recordGatePass } from './lib/gate-pass-record.mjs';
import {
  buildDeployCommand,
  evaluateReleaseGate,
  parseArgs,
  parseGithubRepo,
  parseJobsResponse,
  runReleaseDispatch,
} from './release-dispatch.mjs';

const SHA_BASE = '1111111111111111111111111111111111111111';
const SHA_LATER = '2222222222222222222222222222222222222222';
const SHA_OLDER = '0000000000000000000000000000000000000000';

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

test('parseArgs and parseGithubRepo validate CLI flags and GitHub remote URLs', () => {
  assert.deepEqual(parseArgs(['patch', '--dry-run']), {
    bump: 'patch',
    native: 'auto',
    ref: 'main',
    dryRun: true,
    wait: true,
    pollMs: 15_000,
    repo: null,
  });
  assert.deepEqual(parseArgs(['minor', '--native=force', '--ref=main', '--no-wait', '--poll-ms=0']), {
    bump: 'minor',
    native: 'force',
    ref: 'main',
    dryRun: false,
    wait: false,
    pollMs: 0,
    repo: null,
  });
  assert.throws(() => parseArgs([]), /bump must be one of/);
  assert.throws(() => parseArgs(['patch', '--native=bogus']), /--native must be one of/);
  assert.equal(parseGithubRepo('https://github.com/tribgames/mixdog.git'), 'tribgames/mixdog');
  assert.equal(parseGithubRepo('git@github.com:tribgames/mixdog.git'), 'tribgames/mixdog');
  assert.equal(parseGithubRepo('https://example.com/tribgames/mixdog'), null);
  assert.deepEqual(buildDeployCommand({ ref: 'main', bump: 'patch', native: 'auto' }), [
    'workflow',
    'run',
    'deploy.yml',
    '--ref',
    'main',
    '-f',
    'bump=patch',
    '-f',
    'native=auto',
  ]);
});

test('parseJobsResponse flattens paginated --slurp gh api responses', () => {
  const slurped = [
    {
      total_count: 3,
      jobs: [
        { id: 1, name: 'changes' },
        { id: 2, name: 'runtime' },
      ],
    },
    { total_count: 3, jobs: [{ id: 3, name: 'complete' }] },
  ];
  assert.deepEqual(
    parseJobsResponse(slurped).map((job) => job.name),
    ['changes', 'runtime', 'complete']
  );
  assert.deepEqual(
    parseJobsResponse({ total_count: 1, jobs: [{ id: 9, name: 'complete' }] }).map((job) => job.name),
    ['complete']
  );
});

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

test('evaluateReleaseGate refuses when a newer push gate for a later commit is running, but ignores older cancelling runs', () => {
  const passedBase = makeRun({ id: 100, run_number: 500, head_sha: SHA_BASE, created_at: '2026-12-07T06:00:00Z' });
  const newerRunning = makeRun({
    id: 101,
    run_number: 501,
    head_sha: SHA_LATER,
    status: 'in_progress',
    conclusion: null,
    created_at: '2026-12-07T06:10:00Z',
    html_url: 'https://github.com/tribgames/mixdog/actions/runs/101',
  });
  const blocked = evaluateReleaseGate({
    targetSha: SHA_BASE,
    runs: [newerRunning, passedBase],
    jobsByRunId: new Map([[passedBase.id, fullGateJobs('success')]]),
  });
  assert.equal(blocked.action, 'refuse');
  assert.equal(blocked.reason, 'newer_push_gate_running');
  assert.match(blocked.message, /#101/);
  assert.match(blocked.message, /2222222/);

  // An older commit's run still winding down must not block a newer commit that already passed.
  const olderCancelling = makeRun({
    id: 99,
    run_number: 499,
    head_sha: SHA_OLDER,
    status: 'in_progress',
    conclusion: null,
    created_at: '2026-12-07T05:50:00Z',
  });
  const allowed = evaluateReleaseGate({
    targetSha: SHA_BASE,
    runs: [passedBase, olderCancelling],
    jobsByRunId: new Map([[passedBase.id, fullGateJobs('success')]]),
  });
  assert.equal(allowed.action, 'dispatch');
});

test('evaluateReleaseGate waits with exact job progress while target push gate is running', () => {
  const running = makeRun({ status: 'in_progress', conclusion: null });
  const waiting = evaluateReleaseGate({
    targetSha: SHA_BASE,
    runs: [running],
    jobsByRunId: new Map([
      [
        running.id,
        [
          { id: 1, name: 'changes', status: 'completed', conclusion: 'success' },
          { id: 2, name: 'core (windows-latest)', status: 'in_progress', conclusion: null },
          { id: 3, name: 'complete', status: 'queued', conclusion: null },
        ],
      ],
    ]),
  });
  assert.equal(waiting.action, 'wait');
  assert.equal(waiting.reason, 'gate_running');
  assert.match(waiting.message, /#24819201/);
  assert.match(waiting.message, /1\/3 jobs completed/);
  assert.match(waiting.message, /core \(windows-latest\)/);
  assert.match(waiting.message, /1 queued/);
});

test('runReleaseDispatch waits for in-progress gate, reports informational local pass, and honors --dry-run', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-release-dispatch-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const passFile = gatePassFilePath(dir);
  assert.equal(recordGatePass(passFile, SHA_BASE, { passedAt: '2026-12-07T05:55:00.000Z', durationMs: 42_500 }), null);

  let poll = 0;
  const dispatchedCalls = [];
  const logs = [];
  const gitRunner = (args) => {
    if (args[0] === 'remote') return 'https://github.com/tribgames/mixdog.git\n';
    if (args[0] === 'ls-remote') return `${SHA_BASE}\trefs/heads/main\n`;
    if (args[0] === 'show') return '1796575000\n';
    throw new Error(`unexpected git args: ${args.join(' ')}`);
  };
  const ghRunner = (args) => {
    if (args[0] === 'workflow') {
      dispatchedCalls.push(args);
      return '';
    }
    if (args[1].includes('/actions/workflows/release-gate.yml/runs')) {
      poll += 1;
      const run = poll === 1 ? makeRun({ status: 'in_progress', conclusion: null }) : makeRun();
      return JSON.stringify({ total_count: 1, workflow_runs: [run] });
    }
    if (args[3]?.includes('/jobs?')) {
      const jobs =
        poll === 1
          ? [
              { id: 101, name: 'changes', status: 'completed', conclusion: 'success' },
              { id: 102, name: 'core (windows-latest)', status: 'in_progress', conclusion: null },
            ]
          : fullGateJobs('success');
      return JSON.stringify([{ total_count: jobs.length, jobs }]);
    }
    throw new Error(`unexpected gh args: ${args.join(' ')}`);
  };

  let sleeps = 0;
  const result = await runReleaseDispatch({
    bump: 'patch',
    native: 'auto',
    ref: 'main',
    dryRun: false,
    pollMs: 1,
    gitRunner,
    ghRunner,
    sleep: async () => {
      sleeps += 1;
    },
    passFile,
    log: (line) => logs.push(line),
  });

  assert.equal(result.action, 'dispatch');
  assert.equal(result.dispatched, true);
  assert.equal(sleeps, 1);
  assert.equal(dispatchedCalls.length, 1);
  assert.deepEqual(dispatchedCalls[0], [
    'workflow',
    'run',
    'deploy.yml',
    '--ref',
    'main',
    '-f',
    'bump=patch',
    '-f',
    'native=auto',
  ]);
  assert.ok(logs.some((line) => line.includes('recorded pass for 1111111') && line.includes('informational')));
  assert.ok(
    logs.some(
      (line) => line.includes('Waiting for Release Gate run #24819201') && line.includes('core (windows-latest)')
    )
  );

  // Dry run with no recorded local pass still decides `dispatch` without calling `gh workflow run`.
  const dryLogs = [];
  const dryDispatches = [];
  const dryResult = await runReleaseDispatch({
    bump: 'minor',
    native: 'auto',
    ref: 'main',
    dryRun: true,
    gitRunner,
    ghRunner: (args) => {
      if (args[0] === 'workflow') {
        dryDispatches.push(args);
        return '';
      }
      if (args[1].includes('/runs')) return JSON.stringify({ total_count: 1, workflow_runs: [makeRun()] });
      if (args[3]?.includes('/jobs?')) return JSON.stringify([{ total_count: 3, jobs: fullGateJobs('success') }]);
      throw new Error(`unexpected gh args: ${args.join(' ')}`);
    },
    passFile: join(dir, 'missing-passes.json'),
    log: (line) => dryLogs.push(line),
  });
  assert.equal(dryResult.action, 'dispatch');
  assert.equal(dryResult.dispatched, false);
  assert.equal(dryDispatches.length, 0);
  assert.ok(dryLogs.some((line) => line.includes('no recorded pass for 1111111') && line.includes('informational')));
  assert.ok(
    dryLogs.some((line) => line.includes('dry-run: would run gh workflow run deploy.yml --ref main -f bump=minor'))
  );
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
