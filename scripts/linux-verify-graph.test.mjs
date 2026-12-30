// GitHub's needs/if rules as modelled here:
//  - Implicit `success()` requires every ancestor in the needs chain, transitive ones included, to have succeeded.
//  - failure() is true only if an ancestor failed (skips do not count); cancelled() is the run-level flag; always() is true.
//  - A reusable-workflow call job (`uses:`) runs the called workflow's jobs: failure/cancelled if any inner job
//    failed/was cancelled, skipped if all were skipped, else success.
//  - Not modelled: matrix expansion, step-level behaviour, `[linux-full]` commit messages and tag refs in the plan job.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import { parse } from 'yaml'; // throws on duplicate mapping keys

const read = (name) => readFileSync(new URL(`../.github/workflows/${name}`, import.meta.url), 'utf8');
const load = (name) => parse(read(name));
const verify = load('linux-desktop-verify.yml');
const release = load('release.yml');

const STATUS_FN = /\b(success|failure|always|cancelled)\(\)/;
const needsOf = (job) => [job.needs ?? []].flat();

function ancestorsOf(jobs, name, seen = new Set()) {
  for (const dep of needsOf(jobs[name])) {
    if (!seen.has(dep)) {
      seen.add(dep);
      ancestorsOf(jobs, dep, seen);
    }
  }
  return seen;
}

/** Does the job run, given the results of the jobs that finished before it? */
function jobRuns(jobs, name, { results, outputs, inputs, cancelled }) {
  const job = jobs[name];
  const ancestors = [...ancestorsOf(jobs, name)].map((dep) => results[dep]);
  const needs = Object.fromEntries(
    needsOf(job).map((dep) => [dep, { result: results[dep], outputs: outputs[dep] ?? {} }])
  );
  const fns = {
    success: () => ancestors.every((result) => result === 'success'),
    failure: () => ancestors.includes('failure'),
    always: () => true,
    cancelled: () => cancelled,
  };
  let expr =
    job.if === undefined
      ? 'success()'
      : String(job.if)
          .trim()
          .replace(/^\$\{\{([\s\S]*)\}\}$/, '$1');
  if (!STATUS_FN.test(expr)) expr = `success() && (${expr})`; // implicit success()
  const js = expr
    .replace(/\b(success|failure|always|cancelled)\(\)/g, '__fns.$1()')
    .replace(/\bneeds\.([\w-]+)/g, (_, dep) => `__needs[${JSON.stringify(dep)}]`)
    .replace(/\binputs\.(\w+)/g, '__inputs.$1');
  assert.doesNotMatch(js.replace(/'[^']*'/g, "''"), /[^\w\s.[\]"'()&|!=-]/, `unsupported expression: ${expr}`);
  return Boolean(new Function('__fns', '__needs', '__inputs', `return (${js});`)(fns, needs, inputs));
}

const aggregate = (results) => {
  const values = Object.values(results);
  if (values.includes('failure')) return 'failure';
  if (values.includes('cancelled')) return 'cancelled';
  return values.every((result) => result === 'skipped') ? 'skipped' : 'success';
};

/** `with:` of a call job merged over the callee's workflow_call input defaults. */
function callInputs(callee, withMap = {}) {
  const defaults = Object.fromEntries(
    Object.entries(callee.on.workflow_call?.inputs ?? {}).map(([k, v]) => [k, v.default])
  );
  return { ...defaults, ...withMap };
}

/**
 * Run a workflow graph. `nested[job]` = { wf, outcomes, nested } makes a `uses:` job
 * run the called workflow; `outcomes[job]` forces the result of a job that runs.
 * Returns { results, inner } with inner[job] the nested run of a call job.
 */
function runWorkflow(wf, { inputs = {}, outcomes = {}, cancelled = false, nested = {}, only } = {}) {
  const jobs = only ? Object.fromEntries(only.map((name) => [name, wf.jobs[name]])) : wf.jobs;
  const results = {};
  const inner = {};
  // plan.full mirrors the plan job's shell: INPUT_FULL === 'true'
  const outputs = { plan: { full: String(inputs.full === true) } };
  const pending = new Set(Object.keys(jobs));
  while (pending.size) {
    const ready = [...pending].filter((name) => needsOf(jobs[name]).every((dep) => dep in results));
    assert.ok(ready.length, 'needs graph has a cycle or unknown dependency');
    for (const name of ready) {
      pending.delete(name);
      if (!jobRuns(jobs, name, { results, outputs, inputs, cancelled })) {
        results[name] = 'skipped';
        continue;
      }
      const call = nested[name];
      if (call) {
        inner[name] = runWorkflow(call.wf, {
          inputs: callInputs(call.wf, jobs[name].with),
          outcomes: call.outcomes,
          nested: call.nested,
          cancelled,
        });
        results[name] = outcomes[name] ?? aggregate(inner[name].results);
      } else {
        results[name] = outcomes[name] ?? 'success';
      }
    }
  }
  return { results, inner };
}

const PACKAGE_PROOFS = ['plan', 'verify', 'build-next', 'update-path', 'container-smoke'];

const publishSubgraph = () => [...ancestorsOf(release.jobs, 'publish'), 'publish'];
const releaseRun = (nestedOutcomes = {}, outcomes = {}, nestedTestsOutcomes = {}) =>
  runWorkflow(release, {
    only: publishSubgraph(),
    outcomes,
    nested: {
      'linux-native-tools-x64': { wf: load('linux-native-tools.yml') },
      'linux-native-tools-arm64': { wf: load('linux-native-tools.yml') },
      'linux-verify-tests': { wf: verify, outcomes: nestedTestsOutcomes, nested: {} },
      'linux-verify-full': { wf: verify, outcomes: nestedOutcomes, nested: {} },
    },
  });

test('release.yml: native tools built once, the full lane consumes them, and publish gates on every proof', () => {
  const calls = Object.entries(release.jobs).filter(
    ([, job]) => job.uses === './.github/workflows/linux-native-tools.yml'
  );
  assert.deepEqual(
    calls.map(([name, job]) => [name, job.with.arch]),
    [
      ['linux-native-tools-x64', 'x64'],
      ['linux-native-tools-arm64', 'arm64'],
    ]
  );
  const testsCall = release.jobs['linux-verify-tests'];
  assert.equal(testsCall.uses, './.github/workflows/linux-desktop-verify.yml');
  assert.equal(testsCall.with.native_tools_prebuilt, true);
  assert.equal(testsCall.with.tests_only, true);
  assert.equal(testsCall.with.arm64_tests_only, true);
  assert.ok(needsOf(testsCall).includes('linux-native-tools-arm64'));
  assert.equal(testsCall.if, undefined, 'a skipped verify-tests would skip publish silently');

  const full = release.jobs['linux-verify-full'];
  assert.equal(full.uses, './.github/workflows/linux-desktop-verify.yml');
  assert.equal(full.with.native_tools_prebuilt, true);
  assert.equal(full.with.full, true);
  assert.equal(full.with.skip_tests, true);
  const producers = ancestorsOf(release.jobs, 'linux-verify-full');
  for (const [name] of calls) assert.ok(producers.has(name), name);
  assert.equal(full.if, undefined, 'a skipped verify-full would skip publish silently');
  // the draft is sealed, and the refs pushed, only after the proofs; publish follows both
  for (const dep of ['linux-verify-tests', 'linux-verify-full', 'linux-verify-sha-gate'])
    assert.ok(needsOf(release.jobs['seal-release']).includes(dep), `seal-release must need ${dep}`);
  for (const job of ['push-release-refs', 'publish'])
    assert.ok(needsOf(release.jobs[job]).includes('seal-release'), `${job} must need seal-release`);
  assert.equal(release.jobs['seal-release'].if, undefined);
  assert.equal(release.jobs.publish.if, undefined);
  for (const [name, job] of calls) {
    const deps = ancestorsOf(release.jobs, `desktop-linux-${job.with.arch}`);
    assert.deepEqual(
      [...deps].filter((dep) => dep.startsWith('linux-native-tools-')),
      [name]
    );
  }
  assert.match(read('desktop-package.yml'), /name: native-tools-glibc228-\$\{\{ inputs\.arch \}\}/);
});

test('release graph (reusable call simulated): publish runs only when every inner proof really ran', () => {
  const ok = releaseRun();
  assert.equal(ok.results['linux-verify-tests'], 'success');
  assert.equal(ok.results['linux-verify-full'], 'success');
  assert.equal(ok.results.publish, 'success');
  const innerTests = ok.inner['linux-verify-tests'].results;
  assert.equal(innerTests['native-tools'], 'skipped');
  assert.equal(innerTests.plan, 'success');
  assert.equal(innerTests.tests, 'success');
  const inner = ok.inner['linux-verify-full'].results;
  assert.equal(inner['native-tools'], 'skipped');
  assert.equal(inner.tests, 'skipped');
  for (const name of PACKAGE_PROOFS)
    assert.equal(inner[name], 'success', `${name} must have run inside the release call`);

  const testsFailed = releaseRun({}, {}, { tests: 'failure' });
  assert.equal(testsFailed.results['linux-verify-tests'], 'failure');
  assert.equal(testsFailed.results.publish, 'skipped');

  const failed = releaseRun({ 'update-path': 'failure' });
  assert.equal(failed.results['linux-verify-full'], 'failure');
  assert.equal(failed.results.publish, 'skipped');

  for (const arch of ['arm64', 'x64']) {
    const failed = releaseRun({}, { [`linux-native-tools-${arch}`]: 'failure' });
    assert.equal(failed.results['linux-verify-tests'], arch === 'arm64' ? 'skipped' : 'success');
    assert.equal(failed.results['linux-verify-full'], 'skipped');
    assert.equal(failed.results.publish, 'skipped');
  }

  for (const packager of ['desktop-linux-x64', 'desktop-linux-arm64']) {
    const packageFailed = releaseRun({}, { [packager]: 'failure' });
    assert.equal(packageFailed.results['linux-verify-full'], 'skipped', packager);
    assert.equal(packageFailed.results.publish, 'skipped', packager);
  }
  // The packagers start after build-desktop-once and publish blocks on it too.
  const buildFailed = releaseRun({}, { 'desktop-build': 'failure' });
  for (const job of [
    'desktop-windows',
    'desktop-darwin-arm64',
    'desktop-darwin-x64',
    'desktop-linux-x64',
    'desktop-linux-arm64',
  ])
    assert.ok(needsOf(release.jobs[job]).includes('desktop-build'), job);
  assert.equal(buildFailed.results.publish, 'skipped');
  const relay = runWorkflow(release, { outcomes: { 'desktop-build': 'failure' }, inputs: { mobile_version: '' } });
  assert.equal(relay.results['stage-relay'], 'skipped');
  assert.equal(relay.results['deploy-relay'], 'skipped');
});

test('npm failure fails the release without blocking the matching web client after GitHub publication', () => {
  const npm = Object.keys(release.jobs).find((name) =>
    release.jobs[name].steps?.some((step) => /publish-npm\.mjs publish /.test(step.run))
  );
  assert.ok(npm);
  const inputs = { mobile_version: '0.1.29' };
  const { results } = runWorkflow(release, { inputs, outcomes: { [npm]: 'failure' } });
  assert.equal(results['deploy-relay'], 'success');
  assert.equal(results['publish-mobile-android'], 'success');
  assert.equal(results['publish-mobile-ios'], 'success');
  assert.equal(aggregate(results), 'failure');
  assert.ok(!ancestorsOf(release.jobs, 'deploy-relay').has(npm));

  const unpublished = runWorkflow(release, { inputs, outcomes: { publish: 'failure' } });
  assert.equal(unpublished.results['deploy-relay'], 'skipped');
  assert.equal(unpublished.results[npm], 'skipped');
});
