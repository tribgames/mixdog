import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, unlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { generateRunReport, pricedCost, rateFor, writeRunReport } from './run-report.mjs';

function measuredContract(overrides = {}) {
  return {
    rulesHash: 'sha256:rules',
    toolContractHash: 'sha256:tools',
    promptSurfaceHash: 'sha256:prompt',
    ...overrides,
  };
}

function fixture(root, name, fingerprint, start, agentSeconds, options = {}) {
  const jobsDir = join(root, name);
  const runDir = join(jobsDir, '2026-08-15__00-00-00');
  mkdirSync(runDir, { recursive: true });
  const errorIndex = Number.isInteger(options.errorIndex) ? options.errorIndex : null;
  // Default shape: one trial per task over tasks a/b, wall clock equal to the
  // agent phase unless options.wallSeconds stretches it. `options.trials`
  // instead builds arbitrary per-task trial lists for k>1 pairing scenarios.
  const trialSpecs = options.trials?.map((spec, index) => ({
    dirName: `${spec.task}__r${index}`,
    task: spec.task,
    index,
    reward: Object.hasOwn(spec, 'reward') ? spec.reward : 1,
    agentSeconds: spec.agentSeconds ?? 10,
    wallSeconds: spec.wallSeconds ?? spec.agentSeconds ?? 10,
    cost: spec.cost ?? 1,
    failed: spec.failed === true,
    usageModel: null,
    traceRows: null,
  })) ?? ['a', 'b'].map((task, index) => ({
    dirName: `${task}__fixture`,
    task,
    index,
    reward: options.rewards && Object.hasOwn(options.rewards, index) ? options.rewards[index] : 1,
    agentSeconds: agentSeconds[index],
    wallSeconds: options.wallSeconds?.[index] ?? agentSeconds[index],
    cost: options.costs?.[index] ?? 1,
    failed: index === errorIndex,
    usageModel: options.usageModels?.[index] ?? null,
    traceRows: index === errorIndex && Array.isArray(options.traceRows) ? options.traceRows : null,
  }));
  writeFileSync(join(jobsDir, 'preset-run.json'), JSON.stringify({
    schemaVersion: 1,
    preset: 'sol-xhigh',
    fingerprint,
    startedAt: start,
    completedAt: new Date(new Date(start).getTime() + 60_000).toISOString(),
    exitCode: 0,
    definition: {
      suite: 'core',
      tasks: [...new Set(trialSpecs.map((spec) => spec.task))],
      routeProfile: 'sol-xhigh',
      routes: { lead: { provider: 'openai-oauth', model: 'gpt-5.6-sol', effort: 'xhigh' } },
      concurrent: 8,
      attempts: options.attempts ?? 1,
      ...(options.effortJudge ? { effortJudge: { mode: options.effortJudge, release: 'effort-judge-v6' } } : {}),
    },
    comparison: options.comparison ?? null,
    ...(options.contract === false ? {} : { contract: options.contract ?? measuredContract() }),
  }));
  writeFileSync(join(runDir, 'result.json'), JSON.stringify({
    started_at: start,
    finished_at: new Date(new Date(start).getTime() + 60_000).toISOString(),
    n_total_trials: trialSpecs.length,
    stats: {
      n_completed_trials: trialSpecs.length,
      n_errored_trials: trialSpecs.filter((spec) => spec.failed).length,
      n_running_trials: 0,
      n_pending_trials: 0,
      n_cancelled_trials: 0,
      n_retries: 0,
      n_input_tokens: 100,
      n_cache_tokens: 50,
      n_output_tokens: 20,
    },
  }));
  for (const spec of trialSpecs) {
    const trialDir = join(runDir, spec.dirName);
    mkdirSync(trialDir);
    const trialStart = new Date(new Date(start).getTime() + spec.index * 1_000);
    const agentFinish = new Date(trialStart.getTime() + spec.agentSeconds * 1_000);
    writeFileSync(join(trialDir, 'result.json'), JSON.stringify({
      task_id: { name: spec.task },
      started_at: trialStart.toISOString(),
      finished_at: new Date(trialStart.getTime() + spec.wallSeconds * 1_000).toISOString(),
      ...(spec.reward == null ? {} : { verifier_result: { rewards: { reward: spec.reward } } }),
      ...(spec.failed ? {
        exception_info: {
          exception_type: 'AgentTimeoutError',
          exception_message: 'Agent execution timed out after 900.0 seconds',
        },
      } : {}),
      agent_execution: {
        started_at: trialStart.toISOString(),
        finished_at: agentFinish.toISOString(),
      },
      ...(!spec.failed ? { agent_result: {
        n_input_tokens: 50,
        n_cache_tokens: 25,
        n_output_tokens: 10,
        cost_usd: spec.cost,
      } } : {}),
    }));
    if (spec.usageModel) {
      const agentDir = join(trialDir, 'agent');
      mkdirSync(agentDir, { recursive: true });
      writeFileSync(join(agentDir, 'usage.json'), JSON.stringify({
        sessions: [{
          models: [spec.usageModel],
          inputTokens: 50,
          cacheTokens: 25,
          cacheWriteTokens: 0,
          outputTokens: 10,
        }],
        totals: {
          inputTokens: 50,
          cacheTokens: 25,
          cacheWriteTokens: 0,
          outputTokens: 10,
        },
      }));
    }
    if (options.decisions?.[spec.index]) {
      const agentDir = join(trialDir, 'agent');
      mkdirSync(agentDir, { recursive: true });
      writeFileSync(
        join(agentDir, 'effort-decisions.jsonl'),
        `${options.decisions[spec.index].map((row) => JSON.stringify(row)).join('\n')}\n`,
      );
    }
    if (spec.traceRows) {
      const agentDir = join(trialDir, 'agent');
      mkdirSync(agentDir, { recursive: true });
      writeFileSync(
        join(agentDir, 'agent-trace.jsonl'),
        `${spec.traceRows.map((row) => JSON.stringify(row)).join('\n')}\n`,
      );
    }
  }
  return jobsDir;
}

test('uses normalized prompt tokens without double-counting cached input', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-context-report-'));
  try {
    const jobsDir = fixture(root, 'jobs-current', 'sha256:context', '2026-08-15T00:00:00.000Z', [10, 20]);
    const agentDir = join(jobsDir, '2026-08-15__00-00-00', 'a__fixture', 'agent');
    mkdirSync(agentDir, { recursive: true });
    writeFileSync(join(agentDir, 'mixdog.txt'), `${JSON.stringify({
      type: 'model.request.completed',
      usage: {
        input_tokens: 107,
        cached_input_tokens: 100,
        cache_write_input_tokens: 0,
      },
    })}\n`);
    writeFileSync(join(agentDir, 'agent-trace.jsonl'), `${JSON.stringify({
      kind: 'usage_raw',
      input_tokens: 107,
      cached_tokens: 100,
      cache_write_tokens: 0,
      output_tokens: 2,
      prompt_tokens: 107,
    })}\n`);
    const report = generateRunReport({ jobsDir, historyRoot: root });
    assert.equal(report.finalContext.medianTokens, 107);
    assert.equal(report.finalContext.trials, 1);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('ranks only clean equal-score runs with the same preset fingerprint', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-report-'));
  try {
    const fingerprint = 'sha256:same';
    const olderDir = fixture(root, 'jobs-old', fingerprint, '2026-08-15T00:00:00.000Z', [10, 20]);
    const older = generateRunReport({ jobsDir: olderDir, historyRoot: root });
    writeRunReport(older);

    const otherDir = fixture(root, 'jobs-other', 'sha256:other', '2026-08-15T00:02:00.000Z', [1, 1]);
    writeRunReport(generateRunReport({ jobsDir: otherDir, historyRoot: root }));

    const currentDir = fixture(root, 'jobs-current', fingerprint, '2026-08-15T00:04:00.000Z', [15, 25]);
    const current = generateRunReport({ jobsDir: currentDir, historyRoot: root });
    writeRunReport(current);

    assert.equal(current.result.clean, true);
    assert.deepEqual(current.comparison.ranks.agentTotalSeconds, {
      rank: 2,
      count: 2,
      best: 30,
      median: 35,
    });
    assert.equal(current.comparison.previous.deltas.agentTotalSeconds, 10);
    assert.equal(current.bottlenecks.deltas.agentSeconds, 10);
    assert.equal(current.bottlenecks.slowestTask.agentSeconds, 5);
    assert.match(readFileSync(join(currentDir, 'report.md'), 'utf8'), /rank 2\/2/);
    assert.equal(JSON.parse(readFileSync(join(currentDir, 'report.json'), 'utf8')).preset.fingerprint, fingerprint);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('keeps completed runs with missing verifier scores out of clean comparisons', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-missing-score-'));
  try {
    const jobsDir = fixture(root, 'jobs-current', 'sha256:missing-score', '2026-08-15T00:00:00.000Z', [10, 20], {
      rewards: [null, 1],
    });
    const report = generateRunReport({ jobsDir, historyRoot: root });

    assert.equal(report.result.clean, false);
    assert.equal(report.comparison.eligible, false);
    assert.match(formatReport(report), /1\/2 trials have verifier scores/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('diagnoses dirty runs and compares them provisionally with the latest clean run', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-dirty-report-'));
  try {
    const fingerprint = 'sha256:dirty';
    const olderDir = fixture(root, 'jobs-old', fingerprint, '2026-08-15T00:00:00.000Z', [10, 20]);
    writeRunReport(generateRunReport({ jobsDir: olderDir, historyRoot: root }));
    const currentDir = fixture(root, 'jobs-current', fingerprint, '2026-08-15T00:04:00.000Z', [900, 25], {
      errorIndex: 0,
      rewards: [null, 1],
      traceRows: [
        {
          kind: 'usage_raw',
          input_tokens: 123,
          cached_tokens: 100,
          cache_write_tokens: 0,
          output_tokens: 5,
        },
        {
          kind: 'tool',
          iteration: 1,
          tool_name: 'shell',
          tool_args_summary: { command: 'inspect' },
          result_kind: 'normal',
        },
        {
          kind: 'tool',
          iteration: 2,
          tool_name: 'glob',
          tool_args_summary: { pattern: '**/*', path: '/' },
          result_kind: 'error',
          result_error_category: 'timeout/abort',
          result_error_first_line: 'timed out',
        },
      ],
    });
    const report = generateRunReport({ jobsDir: currentDir, historyRoot: root });
    const failed = report.tasks.find((task) => task.task === 'a');

    assert.equal(report.result.clean, false);
    assert.equal(report.comparison.eligible, false);
    assert.equal(report.comparison.provisional, true);
    assert.equal(report.comparison.previous.provisional, true);
    assert.match(report.comparison.previous.jobsDir, /jobs-old/);
    assert.equal(report.bottlenecks.slowestTask.task, 'a');
    assert.deepEqual(report.activity, { providerRequests: 1, toolCalls: 2 });
    assert.deepEqual(report.tokens, { input: 173, cached: 125, cacheWrite: 0, output: 15 });
    assert.equal(failed.trace.providerRequests, 1);
    assert.deepEqual(failed.trace.toolCounts, { glob: 1, shell: 1 });
    assert.equal(failed.trace.failures[0].errorCategory, 'timeout/abort');
    assert.equal(failed.trace.lastCalls.at(-1).tool, 'glob');
    assert.match(formatReport(report), /## Diagnostics/);
    assert.match(formatReport(report), /AgentTimeoutError/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('loads explicitly registered legacy runs without mutating their artifacts', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-history-'));
  try {
    const fingerprint = 'sha256:registered';
    const legacyDir = fixture(root, 'jobs-legacy', fingerprint, '2026-08-15T00:00:00.000Z', [10, 20]);
    unlinkSync(join(legacyDir, 'preset-run.json'));
    writeFileSync(join(root, 'preset-history.json'), JSON.stringify({
      schemaVersion: 1,
      runs: [{
        preset: 'sol-xhigh',
        fingerprint,
        runDir: 'jobs-legacy/2026-08-15__00-00-00',
        verified: { concurrent: 8, attempts: 1, maxRetries: 2 },
      }],
    }));
    const currentDir = fixture(root, 'jobs-current', fingerprint, '2026-08-15T00:04:00.000Z', [15, 25]);
    const report = generateRunReport({ jobsDir: currentDir, historyRoot: root });
    assert.equal(report.comparison.cohortSize, 1);
    assert.equal(report.comparison.previous, null);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('historical runs missing a prompt surface hash do not enter the cohort', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-contractless-'));
  try {
    const fingerprint = 'sha256:contract';
    const olderDir = fixture(root, 'jobs-old', fingerprint, '2026-08-15T00:00:00.000Z', [10, 20], {
      contract: measuredContract({ promptSurfaceHash: undefined }),
    });
    const olderManifest = JSON.parse(readFileSync(join(olderDir, 'preset-run.json'), 'utf8'));
    delete olderManifest.contract.promptSurfaceHash;
    writeFileSync(join(olderDir, 'preset-run.json'), JSON.stringify(olderManifest));
    writeRunReport(generateRunReport({ jobsDir: olderDir, historyRoot: root }));
    const currentDir = fixture(root, 'jobs-current', fingerprint, '2026-08-15T00:04:00.000Z', [15, 25]);
    const current = generateRunReport({ jobsDir: currentDir, historyRoot: root });
    assert.equal(current.comparison.cohortSize, 1);
    assert.equal(current.comparison.previous, null);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('historical runs with a different prompt surface hash do not enter the cohort', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-prompt-hash-'));
  try {
    const fingerprint = 'sha256:prompt-surface';
    const olderDir = fixture(root, 'jobs-old', fingerprint, '2026-08-15T00:00:00.000Z', [10, 20], {
      contract: measuredContract({ promptSurfaceHash: 'sha256:other-prompt' }),
    });
    writeRunReport(generateRunReport({ jobsDir: olderDir, historyRoot: root }));
    const currentDir = fixture(root, 'jobs-current', fingerprint, '2026-08-15T00:04:00.000Z', [15, 25]);
    const current = generateRunReport({ jobsDir: currentDir, historyRoot: root });
    assert.equal(current.comparison.cohortSize, 1);
    assert.equal(current.comparison.previous, null);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('unknown claude identifiers report unsupported cost instead of Opus rates', () => {
  assert.equal(rateFor('claude-sonnet-4-5'), null);
  assert.equal(rateFor('claude-unknown'), null);
  assert.equal(rateFor('grok-4'), null);
  assert.equal(rateFor('gpt-unknown'), null);
  assert.equal(rateFor('constructor'), null);
  assert.equal(rateFor('__proto__'), null);
  assert.equal(pricedCost({ model: 'claude-sonnet-4-5', input: 1e6, output: 1e6 }), null);
  assert.equal(pricedCost({ model: 'gpt-unknown', input: 1e6, output: 1e6 }), null);
  assert.equal(pricedCost({ model: 'constructor', input: 1e6, output: 1e6 }), null);
  assert.equal(pricedCost({ model: '__proto__', input: 1e6, output: 1e6 }), null);
  assert.ok(rateFor('claude-opus-5'));
  assert.ok(rateFor('claude-fable-5'));
  assert.ok(rateFor('claude-haiku-4-5'));
  assert.ok(rateFor('claude-sonnet-5'));
  assert.ok(rateFor('gpt-5.6-sol'));
  assert.equal(pricedCost({ model: 'claude-opus-5', input: 1e6, cached: 0, cacheWrite: 0, output: 0 }), 5);
  assert.equal(pricedCost({ model: 'claude-sonnet-5', input: 1e6, cached: 0, cacheWrite: 0, output: 0 }), 2);
});

test('pairs a full preset with its pinned baseline on settled shared tasks', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-pair-'));
  try {
    fixture(root, 'jobs-baseline', 'sha256:baseline', '2026-08-15T00:00:00.000Z', [20, 40], {
      rewards: [1, 0],
      costs: [2, 2],
    });
    const currentDir = fixture(root, 'jobs-current', 'sha256:current', '2026-08-15T00:04:00.000Z', [15, 25], {
      costs: [1, 1],
      comparison: {
        name: 'fixture-baseline',
        baseline: {
          label: 'Fixture baseline',
          jobsDir: 'jobs-baseline',
          finalContextMedianTokens: 100,
        },
      },
    });
    const report = generateRunReport({ jobsDir: currentDir, historyRoot: root });
    assert.equal(report.pair.sharedTasks, 2);
    assert.deepEqual(report.pair.outcomes, {
      oursOnly: 1,
      baselineOnly: 0,
      bothPass: 1,
      bothFail: 0,
    });
    assert.equal(report.pair.ratios.speedup, 1.5);
    assert.equal(report.pair.ratios.agentSpeedup, 1.5);
    assert.equal(report.pair.ratios.cost, 0.5);
    assert.deepEqual(report.pair.costComparison, {
      comparableTasks: 2,
      totalTasks: 2,
      complete: true,
      oursUsd: 2,
      baselineUsd: 4,
    });
    assert.match(formatReport(report), /Pair: Fixture baseline/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('pair cost ratio uses only tasks priced on both sides and reports partial coverage', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-pair-cost-coverage-'));
  try {
    fixture(root, 'jobs-baseline', 'sha256:baseline', '2026-08-15T00:00:00.000Z', [20, 40], {
      costs: [2, 100],
    });
    const currentDir = fixture(root, 'jobs-current', 'sha256:current', '2026-08-15T00:04:00.000Z', [15, 900], {
      errorIndex: 1,
      rewards: [1, 0],
      costs: [1, 999],
      usageModels: [null, 'unknown-model'],
      comparison: {
        name: 'fixture-baseline',
        baseline: {
          label: 'Fixture baseline',
          jobsDir: 'jobs-baseline',
        },
      },
    });
    const report = generateRunReport({ jobsDir: currentDir, historyRoot: root });
    assert.deepEqual(report.pair.ours.cost, { usd: null, trials: 0, unsupported: true });
    assert.equal(report.pair.baseline.cost.usd, 102);
    assert.equal(report.pair.ratios.cost, 0.5);
    assert.deepEqual(report.pair.costComparison, {
      comparableTasks: 1,
      totalTasks: 2,
      complete: false,
      oursUsd: 1,
      baselineUsd: 2,
    });
    assert.match(formatReport(report), /1\/2 cost-comparable tasks; partial coverage/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('pair speed is the full trial wall clock, not the agent phase alone', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-pair-wall-'));
  try {
    fixture(root, 'jobs-baseline', 'sha256:baseline', '2026-08-15T00:00:00.000Z', [20, 40], {
      wallSeconds: [30, 50],
      costs: [2, 2],
    });
    const currentDir = fixture(root, 'jobs-current', 'sha256:current', '2026-08-15T00:04:00.000Z', [15, 25], {
      wallSeconds: [20, 20],
      costs: [1, 1],
      comparison: {
        name: 'fixture-baseline',
        baseline: { label: 'Fixture baseline', jobsDir: 'jobs-baseline' },
      },
    });
    const report = generateRunReport({ jobsDir: currentDir, historyRoot: root });
    assert.equal(report.pair.ratios.speedup, 2);
    assert.equal(report.pair.ratios.agentSpeedup, 1.5);
    assert.deepEqual(report.pair.timeComparison, { comparableTrials: 2, totalTrials: 2 });
    assert.equal(report.pair.ours.wallTotalSeconds, 40);
    assert.equal(report.pair.baseline.wallTotalSeconds, 80);
    assert.match(formatReport(report), /Wall speedup: \*\*2\.00x\*\* \(agent 1\.50x\)/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('pairs k>1 runs trial for trial and cycles a shorter baseline', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-pair-k-'));
  try {
    fixture(root, 'jobs-baseline-k2', 'sha256:base-k2', '2026-08-15T00:00:00.000Z', [], {
      trials: [
        { task: 'a', reward: 1, agentSeconds: 10, wallSeconds: 20 },
        { task: 'a', reward: 0, agentSeconds: 10, wallSeconds: 40 },
      ],
    });
    const equalDir = fixture(root, 'jobs-current-k2', 'sha256:ours-k2', '2026-08-15T00:04:00.000Z', [], {
      attempts: 2,
      trials: [
        { task: 'a', reward: 0, agentSeconds: 10, wallSeconds: 10 },
        { task: 'a', reward: 1, agentSeconds: 10, wallSeconds: 20 },
      ],
      comparison: {
        name: 'fixture-baseline',
        baseline: { label: 'Fixture baseline', jobsDir: 'jobs-baseline-k2' },
      },
    });
    const equal = generateRunReport({ jobsDir: equalDir, historyRoot: root });
    // Pass-first pairing: outcomes equal the per-task overlap, never the
    // accidental trial order.
    assert.equal(equal.pair.sharedTasks, 2);
    assert.deepEqual(equal.pair.outcomes, { oursOnly: 0, baselineOnly: 0, bothPass: 1, bothFail: 1 });
    assert.equal(equal.pair.ratios.speedup, 2);

    fixture(root, 'jobs-baseline-k1', 'sha256:base-k1', '2026-08-15T00:00:00.000Z', [], {
      trials: [{ task: 'a', reward: 1, agentSeconds: 10, wallSeconds: 30 }],
    });
    const cycledDir = fixture(root, 'jobs-current-cycled', 'sha256:ours-cycled', '2026-08-15T00:08:00.000Z', [], {
      attempts: 2,
      trials: [
        { task: 'a', reward: 1, agentSeconds: 10, wallSeconds: 10 },
        { task: 'a', reward: 0, agentSeconds: 10, wallSeconds: 20 },
      ],
      comparison: {
        name: 'fixture-baseline',
        baseline: { label: 'Fixture baseline', jobsDir: 'jobs-baseline-k1' },
      },
    });
    const cycled = generateRunReport({ jobsDir: cycledDir, historyRoot: root });
    assert.equal(cycled.pair.sharedTasks, 2);
    assert.deepEqual(cycled.pair.outcomes, { oursOnly: 0, baselineOnly: 1, bothPass: 1, bothFail: 0 });
    assert.equal(cycled.pair.ratios.speedup, 2);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

const skippedRow = { chosen: 'xhigh', base: 'medium', skipped: 'default-outside-auto-range' };
const judgedRow = { chosen: 'xhigh', base: 'medium', effort: 'high', step: 1 };

test('effort judge on with every decision skipped marks the run not clean', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-effort-skipped-'));
  try {
    const jobsDir = fixture(root, 'jobs-skipped', 'sha256:effort', '2026-08-15T00:00:00.000Z', [10, 20], {
      effortJudge: 'steps',
      decisions: [[skippedRow, skippedRow], [skippedRow]],
    });
    const report = generateRunReport({ jobsDir, historyRoot: root });
    assert.deepEqual(report.effortJudge, {
      mode: 'steps',
      judged: 0,
      skipped: { 'default-outside-auto-range': 3 },
      trials: 2,
      trialsWithoutJudgment: 2,
    });
    assert.equal(report.result.clean, false);
    assert.equal(report.result.notCleanReasons.length, 1);
    assert.match(report.result.notCleanReasons[0], /judged 0.*default-outside-auto-range/);
    assert.equal(report.comparison.eligible, false);
    assert.match(formatReport(report), /effort-judge NOT APPLIED: 0 judged, 2 trials skipped \(default-outside-auto-range\)/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('effort judge with some judged decisions only adds a summary', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-effort-mixed-'));
  try {
    const jobsDir = fixture(root, 'jobs-mixed', 'sha256:effort', '2026-08-15T00:00:00.000Z', [10, 20], {
      effortJudge: 'steps',
      decisions: [[judgedRow, judgedRow, skippedRow], [skippedRow]],
    });
    const report = generateRunReport({ jobsDir, historyRoot: root });
    assert.deepEqual(report.effortJudge, {
      mode: 'steps',
      judged: 2,
      skipped: { 'default-outside-auto-range': 2 },
      trials: 2,
      trialsWithoutJudgment: 1,
    });
    assert.equal(report.result.clean, true);
    assert.equal(report.result.notCleanReasons, undefined);
    const markdown = formatReport(report);
    assert.match(markdown, /effort-judge steps: 2 judged, 2 skipped/);
    assert.doesNotMatch(markdown, /NOT APPLIED/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('effort judge mode off leaves the report unchanged', () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-tb-effort-off-'));
  try {
    const jobsDir = fixture(root, 'jobs-off', 'sha256:effort', '2026-08-15T00:00:00.000Z', [10, 20], {
      effortJudge: 'off',
      decisions: [[skippedRow], [skippedRow]],
    });
    const report = generateRunReport({ jobsDir, historyRoot: root });
    assert.equal(report.effortJudge, undefined);
    assert.equal(report.result.clean, true);
    assert.equal(report.result.notCleanReasons, undefined);
    assert.doesNotMatch(formatReport(report), /effort-judge/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

function formatReport(report) {
  writeRunReport(report);
  return readFileSync(join(report.paths.jobsDir, 'report.md'), 'utf8');
}
