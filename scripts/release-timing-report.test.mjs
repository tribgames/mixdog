import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import * as timing from './release-timing-report.mjs';
import { budgetKey, buildBudgetReport, buildReleaseTimingReport } from './release-timing-report.mjs';

const CONFIG = {
  over: { percent: 25, minutes: 2 },
  workflows: {
    'gate.yml': {
      main: { minutes: 20, jobs: { build: { minutes: 10, steps: { Compile: 6, Test: 3 } }, slow: { minutes: 6 } } },
      pull_request: { minutes: 30, jobs: { build: { minutes: 25 } } },
    },
  },
};
const at = (minutes) => new Date(Date.UTC(2026, 0, 1) + minutes * 60_000).toISOString();
function job(name, start, steps, extra = {}) {
  let clock = start;
  const timed = Object.entries(steps).map(([step, minutes]) => {
    const started_at = at(clock);
    clock += minutes;
    return { name: step, started_at, completed_at: at(clock) };
  });
  return {
    name,
    conclusion: 'success',
    run_attempt: 1,
    created_at: at(start - 1),
    started_at: at(start),
    completed_at: at(clock),
    steps: timed,
    ...extra,
  };
}
const report = (runs, event = 'push') =>
  buildBudgetReport(
    runs.map((jobs) => ({ jobs })),
    { config: CONFIG, workflow: 'gate.yml', event }
  );

test('a shard and its step share the budget of the whole', () => {
  assert.equal(budgetKey('desktop-slow (3)'), 'desktop-slow');
  assert.equal(budgetKey('core-tests (linux 2/6)'), 'core-tests (linux)');
  assert.equal(budgetKey('runtime (shard 1/1)'), 'runtime');
  assert.equal(budgetKey('Run the desktop slow lane (shard 3/7)'), 'Run the desktop slow lane');
  assert.equal(budgetKey('core-tests (windows)'), 'core-tests (windows)');
});

test('a job clearly over its budget is named with the step that grew, its wait apart', () => {
  const { over, warnings, markdown } = report([[job('build', 5, { Compile: 12, Test: 3.5 })]]);
  assert.deepEqual(
    over.map(({ job: name, minutes, queued, grew }) => [name, minutes, queued, grew.step, grew.minutes, grew.budget]),
    [['build', 15.5, 1, 'Compile', 12, 6]]
  );
  assert.deepEqual(warnings, ['build took 15.5 min, budget 10 min; Compile: 12.0 min (budget 6)']);
  assert.match(markdown, /1 of 1 jobs over budget/);
  assert.match(markdown, /\| \*\*build\*\* \| 15\.5 min \| 10 min \| 1\.0 min \| Compile: 12\.0 min \(budget 6\) \|/);
});

test('a job over by a little, or by a share of a short budget, is within it', () => {
  assert.deepEqual(report([[job('build', 0, { Compile: 12.4 })]]).warnings, []);
  assert.deepEqual(report([[job('slow (1)', 0, { Run: 7.9 })]]).warnings, []);
});

test('the slowest shard counts, and a failed or skipped job does not', () => {
  const { rows } = report([
    [
      job('slow (1)', 0, { Run: 4 }),
      job('slow (2)', 0, { Run: 9 }),
      job('build', 0, { Compile: 50 }, { conclusion: 'failure' }),
    ],
  ]);
  assert.deepEqual(
    rows.map(({ job: name, minutes, over }) => [name, minutes, over]),
    [['slow', 9, true]]
  );
});

test('a skipped step, which GitHub may date to the year 1, and an impossible time count as nothing', () => {
  const completed_at = at(1);
  const never = '0001-01-01T00:00:00Z';
  const run = job('build', 0, { Compile: 13 });
  run.steps.push(
    { name: 'Format', conclusion: 'skipped', started_at: never, completed_at },
    { name: 'Format', conclusion: 'success', started_at: never, completed_at },
    { name: 'Test', conclusion: 'skipped', started_at: at(0), completed_at: at(12) }
  );
  const { over } = report([[run]]);
  assert.deepEqual([over[0].grew.step, over[0].grew.minutes], ['Compile', 13]);
  const jobs = [run, job('late', 0, {}, { started_at: never }), job('off', 500, {}, { conclusion: 'skipped' })];
  const release = buildReleaseTimingReport({ jobs });
  assert.equal(release.currentWorkflowSeconds, 13 * 60);
  assert.doesNotMatch(release.markdown, /Format|Test/);
});

test('the weekly report takes the last runs however old, no rehearsal, and none until three can outvote an outlier', () => {
  const run = (id, extra = {}) => ({
    id,
    event: 'workflow_dispatch',
    conclusion: 'success',
    display_title: 'Deploy',
    ...extra,
  });
  const deploys = [
    run(9, { created_at: '2026-12-24' }),
    run(8, { display_title: 'Release rehearsal on next' }),
    run(7, { conclusion: 'failure' }),
    run(6, { created_at: '2026-12-17' }),
    run(5, { created_at: '2026-11-09' }),
    run(4),
  ];
  assert.deepEqual(timing.lastRuns(deploys, 'workflow_dispatch', 3), [9, 6, 5]);
  assert.deepEqual(timing.lastRuns(deploys.slice(0, 4), 'workflow_dispatch', 5), []);
  const mixed = [run(3, { event: 'push' }), run(2, { event: 'pull_request' }), run(1), run(0, { event: 'push' })];
  assert.deepEqual(timing.lastRuns(mixed, 'push', 10), [3, 1, 0]);
});

test('several runs count by their median, so one busy machine warns of nothing', () => {
  const runs = [11, 30, 10].map((minutes) => [job('build', 0, { Compile: minutes })]);
  assert.deepEqual(report(runs).warnings, []);
  assert.deepEqual(report(runs.slice(0, 2)).warnings, []);
  assert.equal(report([...runs, ...runs.slice(1, 2), ...runs.slice(1, 2)]).over[0].minutes, 30);
});

test('the whole run has a budget too, which the hours between attempts of a re-run do not count against', () => {
  const jobs = [job('build', 0, { Compile: 5 }), job('slow (1)', 40, { Run: 5 })];
  assert.deepEqual(report([jobs]).warnings, ['the whole run took 45.0 min, budget 20 min']);
  assert.deepEqual(report([[jobs[0], { ...jobs[1], run_attempt: 2 }]]).warnings, []);
});

test('a pull request has budgets of its own, and its step names put no markup in the report', () => {
  assert.equal(report([[job('build', 0, { Compile: 20 })]], 'pull_request').over.length, 0);
  const { markdown, warnings } = report(
    [[job('build', 0, { '[x](http://e) | @all <b>\n::error::': 40 })]],
    'pull_request'
  );
  assert.doesNotMatch(`${markdown}${warnings}`, /@all|<b>|\[x\]|\n::error/);
});

test('timing-budgets.json: every gate budget names a job of the gate, and Suite Health reads both workflows', () => {
  const root = new URL('../', import.meta.url);
  const config = JSON.parse(readFileSync(new URL('scripts/ci/timing-budgets.json', root), 'utf8'));
  const gate = readFileSync(new URL('.github/workflows/release-gate.yml', root), 'utf8');
  for (const { minutes, jobs } of Object.values(config.workflows).flatMap(Object.values)) {
    assert.ok(minutes > 0);
    for (const [name, budget] of Object.entries(jobs)) {
      assert.equal(budgetKey(name), name);
      assert.ok(budget.minutes > 0, name);
      for (const [step, took] of Object.entries(budget.steps ?? {}))
        assert.ok(took <= budget.minutes + 1, `${name}: ${step} ${took}`);
    }
  }
  const bases = new Set(
    [...gate.matchAll(/^ {2}([\w-]+):$|^ {4}name: ([\w-]+)/gm)].map((match) => match[1] ?? match[2])
  );
  for (const jobs of Object.values(config.workflows['release-gate.yml']).map((profile) => profile.jobs))
    for (const name of Object.keys(jobs)) assert.ok(bases.has(name.split(' (')[0]), `${name} is no job of the gate`);
  const health = readFileSync(new URL('.github/workflows/suite-health.yml', root), 'utf8');
  assert.match(health, /workflow_run:\s+workflows: \[Release Gate, Deploy\]/);
  assert.doesNotMatch(health, /days ago|created=/, 'a rare workflow has too few runs in a span of time');
  for (const workflow of Object.keys(config.workflows)) assert.ok(health.includes(`'${workflow} `), workflow);
});
