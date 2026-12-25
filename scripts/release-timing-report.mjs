#!/usr/bin/env node

import { appendFile, readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

function payloadJobs(payload) {
  const pages = Array.isArray(payload) ? payload : [payload];
  return pages.flatMap((page) => (Array.isArray(page?.jobs) ? page.jobs : []));
}

// A step or job that never ran may carry the year 1 as its start, beside a real end.
function instant(value) {
  const time = Date.parse(value || '');
  return time > 0 ? time : Number.NaN;
}

function elapsedSeconds({ conclusion, started_at: startedAt, completed_at: completedAt }) {
  if (conclusion === 'skipped') return null;
  const start = instant(startedAt);
  const end = instant(completedAt);
  if (!Number.isFinite(start) || !Number.isFinite(end) || end < start) return null;
  return Math.round((end - start) / 1000);
}

function timingRows(payload) {
  return payloadJobs(payload).flatMap((job) =>
    (job.steps || []).flatMap((step) => {
      const seconds = elapsedSeconds(step);
      if (seconds === null) return [];
      return [
        {
          key: `${job.name} / ${step.name}`,
          job: job.name,
          step: step.name,
          seconds,
        },
      ];
    })
  );
}

function workflowSeconds(payload) {
  const jobs = payloadJobs(payload).filter((job) => job.conclusion !== 'skipped');
  const starts = jobs.map((job) => instant(job.started_at)).filter(Number.isFinite);
  const ends = jobs.map((job) => instant(job.completed_at)).filter(Number.isFinite);
  if (starts.length === 0 || ends.length === 0) return null;
  return Math.round((Math.max(...ends) - Math.min(...starts)) / 1000);
}

function percentChange(current, baseline) {
  if (!(baseline > 0)) return null;
  return Math.round(((current - baseline) / baseline) * 100);
}

export function buildReleaseTimingReport(currentPayload, baselinePayload = []) {
  const currentRows = timingRows(currentPayload);
  const baselineRows = timingRows(baselinePayload);
  const baselineByKey = new Map(baselineRows.map((row) => [row.key, row]));
  const regressions = currentRows
    .flatMap((row) => {
      const baseline = baselineByKey.get(row.key);
      if (!baseline) return [];
      const percent = percentChange(row.seconds, baseline.seconds);
      if (percent === null || percent <= 10 || row.seconds - baseline.seconds < 15) return [];
      return [{ ...row, baselineSeconds: baseline.seconds, percent }];
    })
    .sort((a, b) => b.percent - a.percent || b.seconds - a.seconds);

  const currentWorkflowSeconds = workflowSeconds(currentPayload);
  const baselineWorkflowSeconds = workflowSeconds(baselinePayload);
  const workflowPercent =
    currentWorkflowSeconds !== null && baselineWorkflowSeconds !== null
      ? percentChange(currentWorkflowSeconds, baselineWorkflowSeconds)
      : null;
  const slowest = [...currentRows].sort((a, b) => b.seconds - a.seconds).slice(0, 15);
  const markdown = [
    '## Release timing',
    '',
    `- Current workflow span: ${currentWorkflowSeconds ?? 'n/a'}s`,
    `- Previous successful span: ${baselineWorkflowSeconds ?? 'n/a'}s`,
    `- Material step regressions (>10% and ≥15s): ${regressions.length}`,
    '',
    '| Slowest step | Current | Previous | Change |',
    '| --- | ---: | ---: | ---: |',
    ...slowest.map((row) => {
      const baseline = baselineByKey.get(row.key);
      const change = baseline ? percentChange(row.seconds, baseline.seconds) : null;
      const sign = change !== null && change > 0 ? '+' : '';
      const changeText = change === null ? 'n/a' : `${sign}${change}%`;
      const baselineText = baseline ? `${baseline.seconds}s` : 'n/a';
      return `| ${row.key.replaceAll('|', '\\|')} | ${row.seconds}s | ${baselineText} | ${changeText} |`;
    }),
    '',
  ].join('\n');

  return {
    currentWorkflowSeconds,
    baselineWorkflowSeconds,
    workflowPercent,
    regressions,
    markdown,
  };
}

const minutesOf = (timed) => {
  const seconds = elapsedSeconds(timed);
  return seconds === null ? null : seconds / 60;
};

// A sharded job or step has one budget: `desktop-slow (3)`, `core-tests (linux 2/6)`, `Run the lane (shard 3/7)`.
export const budgetKey = (name) => name.replace(/ \((?:shard )?\d+(?:\/\d+)?\)$/, '').replace(/ \d+\/\d+\)$/, ')');

function median(values) {
  const sorted = [...values].sort((a, b) => a - b);
  const middle = sorted.length >> 1;
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
}

// What one run took per budgeted job: its slowest shard, with that shard's steps.
function measuredJobs(payload, budgets) {
  const slowest = new Map();
  for (const job of payloadJobs(payload)) {
    const key = budgetKey(job.name);
    const minutes = minutesOf(job);
    if (!Object.hasOwn(budgets, key) || job.conclusion !== 'success' || minutes === null) continue;
    if ((slowest.get(key)?.minutes ?? -1) >= minutes) continue;
    const steps = new Map();
    for (const step of job.steps || []) {
      const took = minutesOf(step);
      if (took !== null) steps.set(budgetKey(step.name), (steps.get(budgetKey(step.name)) ?? 0) + took);
    }
    // A re-run's kept jobs carry the times of the attempt that ran them, and a creation after their start.
    slowest.set(key, {
      minutes,
      queued: minutesOf({ started_at: job.created_at, completed_at: job.started_at }),
      steps,
    });
  }
  return slowest;
}

export function budgetsOf(config, workflow, event) {
  return config.workflows[workflow]?.[event === 'pull_request' ? 'pull_request' : 'main'] ?? null;
}

/**
 * The last `count` runs a weekly median is taken of, newest first: of any age, since a release runs once or twice in two weeks.
 * None below three: one outlier moves the median of fewer.
 */
export function lastRuns(runs, event, count) {
  const ids = runs
    .filter((run) => run.conclusion === 'success' && (run.event === 'pull_request') === (event === 'pull_request'))
    // A rehearsal (deploy.yml run-name) runs another set of jobs.
    .filter((run) => !run.display_title.startsWith('Release rehearsal'))
    .map((run) => run.id);
  return ids.length < 3 ? [] : ids.slice(0, count);
}

/** The budgeted jobs of one run, or the medians of several, against scripts/ci/timing-budgets.json. */
export function buildBudgetReport(payloads, { config, workflow, event }) {
  const budgets = budgetsOf(config, workflow, event);
  if (!budgets) throw new Error(`no budgets for ${workflow} (${event})`);
  const { percent, minutes: least } = config.over;
  const isOver = (minutes, budget) => minutes > budget * (1 + percent / 100) && minutes - budget > least;
  // The median of two runs is their mean: one bad run would move it.
  const enough = (count) => payloads.length === 1 || count >= 3;
  const runs = payloads.map((payload) => measuredJobs(payload, budgets.jobs));
  const rows = Object.entries(budgets.jobs).flatMap(([job, budget]) => {
    const seen = runs.flatMap((run) => run.get(job) ?? []);
    if (!seen.length) return [];
    const minutes = median(seen.map((one) => one.minutes));
    const queued = seen.flatMap((one) => one.queued ?? []);
    const [grew] = [...new Set(seen.flatMap((one) => [...one.steps.keys()]))]
      .map((step) => ({
        step,
        minutes: median(seen.map((one) => one.steps.get(step) ?? 0)),
        budget: budget.steps?.[step] ?? 0,
      }))
      .sort((a, b) => b.minutes - b.budget - (a.minutes - a.budget));
    return [
      {
        job,
        runs: seen.length,
        minutes,
        budget: budget.minutes,
        queued: queued.length ? median(queued) : null,
        grew: grew && grew.minutes > grew.budget ? grew : null,
        over: enough(seen.length) && isOver(minutes, budget.minutes),
      },
    ];
  });
  // The span of a re-run counts the hours between its attempts.
  const spans = payloads
    .filter((payload) => payloadJobs(payload).every((job) => (job.run_attempt ?? 1) === 1))
    .flatMap((payload) => workflowSeconds(payload) ?? []);
  const whole = rows.length && spans.length ? median(spans) / 60 : null;
  const over = rows.filter((row) => row.over).sort((a, b) => b.minutes - b.budget - (a.minutes - a.budget));
  const wholeOver = whole !== null && enough(spans.length) && isOver(whole, budgets.minutes);
  const one = payloads.length === 1;
  // A pull request's own workflow names its steps: nothing of a name but plain characters reaches the summary or an issue.
  const plain = (name) => name.replace(/[^\w ,()/'-]/g, '');
  const grewText = ({ grew }) =>
    grew ? `${plain(grew.step)}: ${grew.minutes.toFixed(1)} min (budget ${grew.budget})` : '';
  const line = (row) =>
    `| ${row.over ? `**${row.job}**` : row.job} | ${row.minutes.toFixed(1)} min | ${row.budget} min | ${row.queued === null ? '' : `${row.queued.toFixed(1)} min`} | ${row.over ? grewText(row) : ''} |`;
  const head = ['| Job | Took | Budget | Queued | Step that grew |', '| --- | ---: | ---: | ---: | --- |'];
  const within = rows.filter((row) => !row.over);
  const markdown = [
    `## ${workflow} (${event === 'pull_request' ? 'pull request' : 'main'}): ${over.length ? `${over.length} of ${rows.length} jobs over budget` : `${rows.length} jobs within budget`}`,
    '',
    `Over means more than ${percent}% and ${least} minutes above the budget in scripts/ci/timing-budgets.json.${one ? '' : ` Medians of ${payloads.length} runs.`}`,
    ...(whole === null
      ? []
      : [
          `Whole run: ${wholeOver ? '**' : ''}${whole.toFixed(1)} min${wholeOver ? '**' : ''}, budget ${budgets.minutes} min.`,
        ]),
    '',
    ...(over.length ? [...head, ...over.map(line), ''] : []),
    ...(within.length
      ? [
          `<details><summary>${within.length} jobs within budget</summary>`,
          '',
          ...head,
          ...within.map(line),
          '',
          '</details>',
          '',
        ]
      : []),
  ].join('\n');
  const warnings = over.map(
    (row) =>
      `${row.job} took ${row.minutes.toFixed(1)} min, budget ${row.budget} min${row.grew ? `; ${grewText(row)}` : ''}`
  );
  if (wholeOver) warnings.push(`the whole run took ${whole.toFixed(1)} min, budget ${budgets.minutes} min`);
  return { rows, over, wholeOver, warnings, markdown };
}

function commandValue(value) {
  return String(value).replaceAll('%', '%25').replaceAll('\r', '%0D').replaceAll('\n', '%0A');
}

const readJson = async (path) => JSON.parse(await readFile(path, 'utf8'));
const summarize = async (markdown) => {
  if (process.env.GITHUB_STEP_SUMMARY) await appendFile(process.env.GITHUB_STEP_SUMMARY, `${markdown}\n`);
};

async function reportBudgets([workflow, event, ...paths]) {
  if (!paths.length)
    throw new Error('Usage: release-timing-report.mjs --budgets <workflow.yml> <event> <jobs.json>...');
  const config = await readJson(new URL('./ci/timing-budgets.json', import.meta.url));
  const report = buildBudgetReport(await Promise.all(paths.map(readJson)), { config, workflow, event });
  if (!report.rows.length) {
    console.log(`${workflow} (${event}): no budgeted job of it succeeded.`);
    return;
  }
  await summarize(report.markdown);
  for (const warning of report.warnings) console.log(`::warning title=Over the time budget::${commandValue(warning)}`);
  console.log(`${workflow} (${event}): ${report.over.length} of ${report.rows.length} budgeted jobs over budget.`);
  if (process.env.BUDGET_REPORT && report.warnings.length)
    await appendFile(process.env.BUDGET_REPORT, `${report.markdown}\n`);
}

async function reportRelease([currentPath, baselinePath]) {
  if (!currentPath) throw new Error('Usage: release-timing-report.mjs <current-jobs.json> [baseline-jobs.json]');
  const report = buildReleaseTimingReport(
    await readJson(currentPath),
    baselinePath ? await readJson(baselinePath) : []
  );
  await summarize(report.markdown);
  if (report.workflowPercent > 10 && report.currentWorkflowSeconds - report.baselineWorkflowSeconds >= 30) {
    console.log(
      `::warning title=Release duration regression::Workflow span increased ${report.workflowPercent}% to ${report.currentWorkflowSeconds}s`
    );
  }
  for (const row of report.regressions) {
    console.log(
      `::warning title=Release step regression::${commandValue(row.key)} increased ${row.percent}% (${row.baselineSeconds}s to ${row.seconds}s)`
    );
  }
  console.log(
    `Release timing recorded: ${report.currentWorkflowSeconds ?? 'n/a'}s, ${report.regressions.length} material step regressions.`
  );
}

async function printLastRuns([runsPath, event, count]) {
  const { workflow_runs: runs } = await readJson(runsPath);
  process.stdout.write(
    lastRuns(runs, event, Number(count))
      .map((id) => `${id}\n`)
      .join('')
  );
}

const invokedPath = process.argv[1] ? pathToFileURL(resolve(process.argv[1])).href : '';
if (invokedPath === import.meta.url) {
  const args = process.argv.slice(2);
  if (args[0] === '--budgets') await reportBudgets(args.slice(1));
  else if (args[0] === '--last-runs') await printLastRuns(args.slice(1));
  else await reportRelease(args);
}
