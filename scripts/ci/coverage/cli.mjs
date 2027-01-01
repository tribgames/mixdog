#!/usr/bin/env node
//   node scripts/ci/coverage/cli.mjs inventory --root <checkout> [--sha <commit>] --out <manifest.json> [--report <file>]
//   node scripts/ci/coverage/cli.mjs reconcile --root <checkout> --manifest <manifest.json> --evidence <dir> --rust-lists <dir>
//                                              --sha <commit> --run-id <id> --attempt <n> --repository <owner/name> --workflow <ref>
//   node scripts/ci/coverage/cli.mjs join --manifest <manifest.json> --evidence <dir> --sha <commit> --run-id <id> --attempt <n>
//                                         --repository <owner/name> --workflow <ref>
//   node scripts/ci/coverage/cli.mjs exceptions
//   node scripts/ci/coverage/cli.mjs skips --root <checkout>   (inventory's check of the #[ignore]d Rust tests alone, uncommitted edits included)
//   node scripts/ci/coverage/cli.mjs wiring --root <checkout>
// Exit 0 on success, 1 on problems, 2 on an unknown command.
import { existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { packagesByName } from './adapters.mjs';
import { loadRustLists } from './artifacts.mjs';
import { loadExceptions } from './exceptions.mjs';
import { buildInventory, checkoutProblem, headOf, trackedFiles } from './inventory.mjs';
import { loadPlan } from './plan.mjs';
import { reconcile, reconcileJoin } from './reconcile.mjs';
import { staticSkipProblems } from './static-skips.mjs';
import { readReceipts } from '../receipt.mjs';

function flags(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i += 2) {
    if (!argv[i].startsWith('--') || argv[i + 1] === undefined) throw new Error(`bad argument ${argv[i]}`);
    out[argv[i].slice(2)] = argv[i + 1];
  }
  return out;
}

/** Receipt files below `dir`: every *.json outside a `.children` or `.parts` folder (reconcile follows those itself). */
function receiptFiles(dir) {
  const out = [];
  const walk = (folder) => {
    for (const name of readdirSync(folder).sort()) {
      const path = join(folder, name);
      if (statSync(path).isDirectory()) {
        if (!name.endsWith('.children') && !name.endsWith('.parts')) walk(path);
      } else if (name.endsWith('.json')) out.push(path);
    }
  };
  walk(dir);
  return out;
}

async function wiringCommand({ root, plan }) {
  const { loadActions, loadWorkflows, wiringProblems } = await import('./wiring.mjs');
  const problems = wiringProblems(loadWorkflows(root), plan, loadActions(root));
  for (const problem of problems) console.error(problem);
  if (problems.length) return 1;
  console.log('wiring: every release sink is reached only through the full gate');
  return 0;
}

/** What reconcile will say about the ignored Rust tests and their exceptions, printed; true when there is nothing. */
function ignoredTestsHold({ root, tracked, plan, manifest }) {
  const problems = staticSkipProblems({ root, tracked, plan, manifest, exceptions: loadExceptions(plan) });
  for (const problem of problems) console.error(problem);
  if (problems.length)
    console.error(
      `${problems.length} coverage problem(s) of the ignored Rust tests, told from the sources (scripts/ci/coverage/exceptions.json)`
    );
  return !problems.length;
}

function skipsCommand({ root, plan }) {
  const tracked = trackedFiles(root).filter((path) => existsSync(join(root, path)));
  const { manifest } = buildInventory({ root, tracked, plan });
  if (!ignoredTestsHold({ root, tracked, plan, manifest })) return 1;
  console.log('skips: every ignored Rust test has its reviewed exception, and no such exception is stale');
  return 0;
}

function inventoryCommand({ root, options, plan }) {
  const sha = options.sha ?? headOf(root);
  const problem = checkoutProblem(root, sha);
  if (problem) {
    console.error(problem);
    return 1;
  }
  const tracked = trackedFiles(root);
  const { manifest, errors, stats } = buildInventory({ root, tracked, plan, sha });
  if (options.report) {
    mkdirSync(dirname(resolve(options.report)), { recursive: true });
    writeFileSync(options.report, `${JSON.stringify(errors, null, 1)}\n`);
  }
  if (errors.length) {
    for (const error of errors)
      console.error(`${error.code}: ${error.path}${error.line ? `:${error.line}` : ''} ${error.message}`);
    const byCode = Object.entries(Object.groupBy(errors, (error) => error.code))
      .map(([code, list]) => `${code} ${list.length}`)
      .sort();
    console.error(
      `${errors.length} inventory error(s) in ${stats.files} tracked files of ${sha} (${byCode.join(', ')}): no manifest is written; each needs a route of the plan or a reviewed class`
    );
    return 1;
  }
  if (!ignoredTestsHold({ root, tracked, plan, manifest })) return 1;
  mkdirSync(dirname(resolve(options.out)), { recursive: true });
  writeFileSync(options.out, `${JSON.stringify(manifest)}\n`);
  console.log(`inventory: ${stats.units} test files and targets, digest ${manifest.digest}`);
  return 0;
}

function reconcileCommand({ root, options, plan, context }) {
  const manifest = JSON.parse(readFileSync(options.manifest, 'utf8'));
  const tracked = trackedFiles(root);
  const { byName, errors } = packagesByName(tracked, (path) => readFileSync(join(root, path), 'utf8'));
  const loaded = options['rust-lists']
    ? loadRustLists(options['rust-lists'], plan, { gate: process.env.GATE_NAME, sha: options.sha })
    : { lists: {}, problems: [] };
  const problems = [
    ...loaded.problems,
    ...reconcile({
      manifest,
      plan,
      exceptions: loadExceptions(plan),
      receipts: readReceipts(receiptFiles(options.evidence)),
      context: { ...context, joins: process.env.GATE_JOINS === 'true', gate: process.env.GATE_NAME },
      rustLists: loaded.lists,
      byName,
    }),
  ];
  for (const error of errors) problems.push(`${error.code}: ${error.path} ${error.message}`);
  for (const problem of problems) console.error(problem);
  if (problems.length) {
    console.error(`${problems.length} coverage problem(s): the release is not covered at ${options.sha}`);
    return 1;
  }
  console.log(
    `coverage: every test file and target of ${options.sha} ran a case on each leg that must run it, and every skip is an exact reviewed exception`
  );
  return 0;
}

function joinCommand({ options, plan, context }) {
  const problems = reconcileJoin({
    manifest: JSON.parse(readFileSync(options.manifest, 'utf8')),
    plan,
    exceptions: loadExceptions(plan),
    receipts: readReceipts(receiptFiles(options.evidence)),
    context,
  });
  for (const problem of problems) console.error(problem);
  if (problems.length) {
    console.error(
      `${problems.length} join problem(s): the prepared-environment replacements of ${options.sha} were not executed`
    );
    return 1;
  }
  console.log(`join: every prepared-environment replacement of ${options.sha} passed`);
  return 0;
}

const COMMANDS = {
  wiring: wiringCommand,
  skips: skipsCommand,
  inventory: inventoryCommand,
  reconcile: reconcileCommand,
  join: joinCommand,
};

async function main(argv) {
  const [command, ...rest] = argv;
  const plan = loadPlan();
  if (command === 'exceptions') {
    loadExceptions(plan);
    console.log('exceptions.json: ok');
    return 0;
  }
  const options = flags(rest);
  const context = {
    sha: options.sha,
    runId: options['run-id'],
    attempt: options.attempt,
    repository: options.repository,
    workflow: options.workflow,
    allowReused: process.env.ALLOW_REUSED_EVIDENCE === 'true',
  };
  const run = Object.hasOwn(COMMANDS, command) ? COMMANDS[command] : undefined;
  if (run) return run({ root: resolve(options.root ?? '.'), options, plan, context });
  console.error('usage: cli.mjs inventory|reconcile|join|exceptions|skips|wiring ...');
  return 2;
}
if (process.argv[1] && fileURLToPath(import.meta.url) === fileURLToPath(pathToFileURL(process.argv[1])))
  // exitCode, not exit(): on macOS stderr is an asynchronous pipe and exit() drops what is still buffered.
  process.exitCode = await main(process.argv.slice(2));
