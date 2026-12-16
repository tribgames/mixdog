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

const PROOFS = ['plan', 'tests', 'verify', 'build-next', 'update-path', 'container-smoke'];
const PACKAGE_PROOFS = ['plan', 'verify', 'build-next', 'update-path', 'container-smoke'];
const FULL_LANE_ONLY = ['build-next', 'update-path', 'container-smoke'];
const standalone = (wf = verify, extra = {}) => runWorkflow(wf, { inputs: { full: true }, ...extra }).results;
const asCalledByReleaseTests = (wf = verify, outcomes = {}) =>
  runWorkflow(wf, {
    inputs: callInputs(wf, release.jobs['linux-verify-tests'].with),
    outcomes,
  }).results;
const asCalledByRelease = (wf = verify, outcomes = {}) =>
  runWorkflow(wf, {
    inputs: callInputs(wf, release.jobs['linux-verify-full'].with),
    outcomes,
  }).results;
/** The linux-desktop-verify job conditions as they were before e4c0918d6 (update-path/container-smoke kept implicit success()). */
const brokenVerify = {
  ...verify,
  jobs: {
    ...verify.jobs,
    'update-path': {
      ...verify.jobs['update-path'],
      needs: ['plan', 'verify', 'build-next'],
      if: "needs.plan.outputs.full == 'true'",
    },
    'container-smoke': {
      ...verify.jobs['container-smoke'],
      needs: ['plan', 'verify'],
      if: "needs.plan.outputs.full == 'true'",
    },
  },
};

test('release call (native_tools_prebuilt, full): native-tools skipped, every proof job runs across the split calls', () => {
  const testResults = asCalledByReleaseTests();
  assert.equal(testResults['native-tools'], 'skipped');
  assert.equal(testResults.plan, 'success');
  assert.equal(testResults.tests, 'success');
  for (const name of ['mixdogd', 'server-cores', 'verify', 'build-next', 'update-path', 'container-smoke'])
    assert.equal(testResults[name], 'skipped', `${name} must stay skipped in tests-only call`);

  const results = asCalledByRelease();
  assert.equal(results['native-tools'], 'skipped');
  assert.equal(results.tests, 'skipped');
  for (const name of PACKAGE_PROOFS) assert.equal(results[name], 'success', `${name} must run`);
});
test('standalone dispatch full=true: native-tools builds, every proof job runs', () => {
  const results = standalone();
  assert.equal(results['native-tools'], 'success');
  for (const name of PROOFS) assert.equal(results[name], 'success', `${name} must run`);
});

test('fast lane (push, not full): heavy proofs are skipped, tests and verify still run', () => {
  const { results } = runWorkflow(verify, { inputs: {} });
  for (const name of ['plan', 'native-tools', 'tests', 'verify']) assert.equal(results[name], 'success', name);
  for (const name of FULL_LANE_ONLY) assert.equal(results[name], 'skipped', name);
});

test('failed native-tools, verify or plan blocks the dependent proofs; failure() never counts skips', () => {
  const built = standalone(verify, { outcomes: { 'native-tools': 'failure' } });
  for (const name of ['tests', 'verify', 'build-next', 'update-path', 'container-smoke'])
    assert.equal(built[name], 'skipped', name);
  const failedVerify = asCalledByRelease(verify, { verify: 'failure' });
  for (const name of ['update-path', 'container-smoke']) assert.equal(failedVerify[name], 'skipped', name);
  assert.equal(failedVerify['build-next'], 'success');
  const failedPlan = asCalledByRelease(verify, { plan: 'failure' });
  for (const name of ['verify', 'build-next', 'update-path', 'container-smoke'])
    assert.equal(failedPlan[name], 'skipped', name);
  // failure() is true only for a failed ancestor, not for a skipped one
  const jobs = { a: {}, b: { needs: 'a', if: 'failure()' } };
  assert.equal(jobRuns(jobs, 'b', { results: { a: 'skipped' }, outputs: {}, inputs: {}, cancelled: false }), false);
  assert.equal(jobRuns(jobs, 'b', { results: { a: 'failure' }, outputs: {}, inputs: {}, cancelled: false }), true);
});

test('run cancellation: !cancelled() jobs and implicit-success jobs do not start', () => {
  const { results } = runWorkflow(verify, { inputs: { full: true, native_tools_prebuilt: true }, cancelled: true });
  for (const name of ['tests', 'verify', 'build-next', 'update-path', 'container-smoke'])
    assert.equal(results[name], 'skipped', name);
});

test('implicit success() needs every ancestor to have succeeded (skipped propagates transitively)', () => {
  const jobs = { a: {}, b: { needs: 'a', if: '${{ !cancelled() }}' }, c: { needs: 'b' } };
  const run = (a, b) => jobRuns(jobs, 'c', { results: { a, b }, outputs: {}, inputs: {}, cancelled: false });
  assert.equal(run('success', 'success'), true);
  assert.equal(run('skipped', 'success'), false, 'c skipped although its only direct dep b ran');
  assert.equal(run('failure', 'success'), false);
});

test('regression fixture: before e4c0918d6 the implicit-success proofs were skipped when native-tools was skipped', () => {
  const results = asCalledByRelease(brokenVerify);
  assert.equal(results['native-tools'], 'skipped');
  assert.equal(results.tests, 'skipped');
  for (const name of ['plan', 'verify', 'build-next']) assert.equal(results[name], 'success', name);
  assert.equal(results['update-path'], 'skipped');
  assert.equal(results['container-smoke'], 'skipped');
  // standalone (native-tools builds) was fine, so only the release call was affected
  const built = standalone(brokenVerify);
  for (const name of PROOFS) assert.equal(built[name], 'success', name);
});

test('every job downstream of native-tools/tests/verify has an explicit status condition and accepts a skipped native-tools', () => {
  const direct = (name) =>
    Object.entries(verify.jobs)
      .filter(([, job]) => needsOf(job).includes(name))
      .map(([job]) => job);
  const downstream = new Set();
  const walk = (name) =>
    direct(name).forEach((job) => {
      if (!downstream.has(job)) {
        downstream.add(job);
        walk(job);
      }
    });
  ['native-tools', 'tests', 'verify'].forEach(walk);
  assert.deepEqual([...downstream].sort(), ['build-next', 'container-smoke', 'tests', 'update-path', 'verify']);
  for (const name of downstream) {
    assert.match(String(verify.jobs[name].if), /!cancelled\(\)/, `${name} needs an explicit status condition`);
    if (ancestorsOf(verify.jobs, name).has('native-tools')) {
      assert.ok(needsOf(verify.jobs[name]).includes('native-tools'), `${name} must list native-tools in needs`);
      assert.match(
        String(verify.jobs[name].if),
        /needs\.native-tools\.result == 'skipped'/,
        `${name} must accept a skipped native-tools`
      );
    }
  }
});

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
    [['linux-native-tools-x64', 'x64'], ['linux-native-tools-arm64', 'arm64']]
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
    assert.deepEqual([...deps].filter((dep) => dep.startsWith('linux-native-tools-')), [name]);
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
  for (const name of PACKAGE_PROOFS) assert.equal(inner[name], 'success', `${name} must have run inside the release call`);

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

test('release graph with the pre-fix conditions: publish would have proceeded with the proofs silently skipped', () => {
  const broken = runWorkflow(release, {
    only: publishSubgraph(),
    nested: {
      'linux-native-tools-x64': { wf: load('linux-native-tools.yml') },
      'linux-native-tools-arm64': { wf: load('linux-native-tools.yml') },
      'linux-verify-tests': { wf: brokenVerify },
      'linux-verify-full': { wf: brokenVerify },
    },
  });
  assert.equal(broken.results['linux-verify-full'], 'success', 'inner skips do not fail the reusable call');
  assert.equal(broken.results.publish, 'success');
  assert.equal(broken.inner['linux-verify-full'].results['update-path'], 'skipped');
});

test('a release builds server bundles once and verifies its actual Linux packages', () => {
  assert.equal(release.jobs['server-cores'].uses, './.github/workflows/server-cores-build.yml');
  assert.deepEqual(
    needsOf(release.jobs['server-cores']).filter((job) => job.startsWith('mixdogd')),
    ['mixdogd-linux-x64', 'mixdogd-macos-arm64', 'mixdogd-unix-extra'],
    'server cores need all four Unix legs and no Windows programs'
  );
  assert.ok(needsOf(release.jobs['seal-release']).includes('server-cores'));
  for (const name of [
    'desktop-windows',
    'desktop-darwin-arm64',
    'desktop-darwin-x64',
    'desktop-linux-x64',
    'desktop-linux-arm64',
  ]) {
    const prepareName = `${name}-prepare`;
    const prepareJob = release.jobs[prepareName];
    const packageJob = release.jobs[name];
    assert.equal(prepareJob.uses, './.github/workflows/desktop-package.yml', prepareName);
    assert.equal(prepareJob.with.phase, 'prepare', prepareName);
    assert.equal(prepareJob.secrets, undefined, `${prepareName} receives no signing secrets`);
    assert.ok(needsOf(prepareJob).includes('identity'), `${prepareName} starts after identity`);
    assert.ok(!needsOf(prepareJob).includes('server-cores'), `${prepareName} does not wait on server-cores`);
    assert.ok(!needsOf(prepareJob).some((job) => job.startsWith('mixdogd')), `${prepareName} does not wait on mixdogd`);
    if (name.startsWith('desktop-linux-'))
      assert.ok(needsOf(prepareJob).includes(`linux-native-tools-${prepareJob.with.arch}`), `${prepareName} waits for glibc 2.28 native tools`);
    for (const dep of ['prepare-github-release', 'desktop-build', 'server-cores', prepareName])
      assert.ok(needsOf(packageJob).includes(dep), `${name} waits for ${dep}`);
    assert.equal(packageJob.with.phase, 'package', name);
    assert.equal(packageJob.with.prepared_runtime_id, `\${{ needs.${prepareName}.outputs.prepared_runtime_id }}`, name);
    if (name === 'desktop-windows') {
      assert.ok(needsOf(packageJob).includes('mixdogd-windows'), 'Windows package waits for Windows mixdogd');
      assert.equal(
        packageJob.with.windows_runtime_receipt_id,
        `\${{ needs.${prepareName}.outputs.windows_runtime_receipt_id }}`
      );
    } else {
      assert.ok(!needsOf(packageJob).includes('mixdogd'), `${name} does not wait on Windows mixdogd`);
    }
  }
  assert.ok(needsOf(release.jobs['linux-verify-full']).includes('server-cores'));
  assert.ok(!needsOf(release.jobs['linux-verify-full']).includes('mixdogd'), 'linux-verify-full never waits for Windows mixdogd');
  // The four Unix legs upload their process-tree helper before the mixdogd server-cores waits for.
  const uploads = load('mixdogd-build.yml').jobs.build.steps.map((step) => step.with?.name);
  assert.ok(uploads.indexOf('treerun-${{ matrix.target }}') < uploads.indexOf('mixdogd-${{ matrix.target }}'));
  const desktopPkg = load('desktop-package.yml');
  for (const [name, job] of Object.entries(desktopPkg.jobs))
    assert.doesNotMatch(JSON.stringify(job.steps ?? []), /wait-for-artifact/, `${name} polls for an artifact`);
  assert.equal(desktopPkg.jobs.prepare.if, "inputs.phase == 'prepare'");
  assert.equal(desktopPkg.jobs.package.if, "inputs.phase == 'package'");
  assert.deepEqual(needsOf(desktopPkg.jobs.prepare), []);
  assert.deepEqual(needsOf(desktopPkg.jobs.package), []);
  assert.deepEqual(desktopPkg.jobs.prepare.permissions, { contents: 'read' });
  const prepareText = JSON.stringify(desktopPkg.jobs.prepare.steps);
  assert.doesNotMatch(prepareText, /secrets\.|security (?:delete|list)-keychain/, 'prepare holds no secrets or keychains');
  // Prepared runtime is prepared fresh each release (no prepared-runtime cache or manifest refresh) and handed to package by artifact ID with digest verification.
  for (const jobName of ['prepare', 'package']) {
    const steps = desktopPkg.jobs[jobName].steps;
    assert.equal(steps.find((step) => step.id === 'prepared-runtime'), undefined, `${jobName}: no cross-release prepared-runtime cache`);
    assert.equal(
      steps.find((step) => /Refresh runtime package manifest/.test(step.name ?? '')),
      undefined,
      `${jobName}: no manifest refresh`
    );
  }
  const prepareUpload = desktopPkg.jobs.prepare.steps.find((step) => step.id === 'prepared-runtime-artifact');
  assert.match(prepareUpload.uses, /^actions\/upload-artifact@/);
  assert.equal(desktopPkg.jobs.prepare.outputs.prepared_runtime_id, '${{ steps.prepared-runtime-artifact.outputs.artifact-id }}');
  const receiptUpload = desktopPkg.jobs.prepare.steps.find((step) => step.id === 'windows-runtime-receipt');
  assert.match(receiptUpload.uses, /^actions\/upload-artifact@/);
  assert.equal(desktopPkg.jobs.prepare.outputs.windows_runtime_receipt_id, '${{ steps.windows-runtime-receipt.outputs.artifact-id }}');
  const pkgRuntimeDownload = desktopPkg.jobs.package.steps.find((step) => step.name === 'Download the prepared runtime');
  assert.equal(pkgRuntimeDownload.with['artifact-ids'], '${{ inputs.prepared_runtime_id }}');
  assert.equal(pkgRuntimeDownload.with['digest-mismatch'], 'error');
  const pkgReceiptDownload = desktopPkg.jobs.package.steps.find((step) => step.name === 'Download the prepared Windows runtime join receipt');
  assert.equal(pkgReceiptDownload.with['artifact-ids'], '${{ inputs.windows_runtime_receipt_id }}');
  assert.equal(pkgReceiptDownload.with['digest-mismatch'], 'error');
  const packageText = JSON.stringify(desktopPkg.jobs.package.steps);
  assert.doesNotMatch(packageText, /prepare:runtime|computer-native-package/, 'package never rebuilds or re-tests the prepared runtime');
  // macOS prepare puts rustup shims ahead of /opt/homebrew/bin so cargo resolves rustup's pinned toolchain (with x86_64-apple-darwin) rather than Homebrew rust.
  const prepSteps = desktopPkg.jobs.prepare.steps;
  const macPathIdx = prepSteps.findIndex((step) => step.name === 'Prepare macOS PATH');
  const rustupPathIdx = prepSteps.findIndex((step) => /rustup/i.test(step.name ?? '') && /GITHUB_PATH/.test(step.run ?? ''));
  const rustInstallIdx = prepSteps.findIndex((step) => /^dtolnay\/rust-toolchain@/.test(step.uses ?? ''));
  assert.ok(macPathIdx >= 0 && rustupPathIdx > macPathIdx && rustupPathIdx < rustInstallIdx, 'rustup shims precede Homebrew on PATH before Rust setup');
  const stage = desktopPkg.jobs.package.steps.find((step) => step.uses === './.github/actions/stage-mixdogd');
  assert.deepEqual(stage.with, { target: '${{ steps.helper.outputs.target }}' });
  assert.equal(release.jobs['linux-verify-full'].with.server_cores_prebuilt, true);
  assert.equal(release.jobs['linux-verify-full'].with.packages_prebuilt, true);
  const called = asCalledByRelease();
  assert.equal(called['server-cores'], 'skipped');
  assert.equal(standalone()['server-cores'], 'success');
  const failed = standalone(verify, { outcomes: { 'server-cores': 'failure' } });
  for (const name of ['verify', 'build-next', 'update-path', 'container-smoke']) assert.equal(failed[name], 'skipped');
});

test('release: Linux proofs use the packagers’ immutable artifacts and do not repeat the x64 test suites', () => {
  const full = release.jobs['linux-verify-full'];
  const desktopPackage = load('desktop-package.yml');
  for (const arch of ['x64', 'arm64']) {
    const job = `desktop-linux-${arch}`;
    assert.ok(needsOf(full).includes(job), `verification must wait for ${job}'s artifact ID`);
    assert.ok(needsOf(release.jobs.publish).includes(job), `publish still needs ${job}`);
    assert.equal(release.jobs[job].uses, './.github/workflows/desktop-package.yml');
    assert.equal(release.jobs[job].with.arch, arch);
    assert.equal(full.with[`package_${arch}_id`], `\${{ needs.${job}.outputs.linux_package_id }}`);
  }
  const packager = desktopPackage.jobs.package;
  const upload = packager.steps.find((step) => step.name === 'Upload the Linux packages for verification');
  assert.match(upload.uses, /^actions\/upload-artifact@/);
  assert.equal(packager.outputs.linux_package_id, `\${{ steps.${upload.id}.outputs.artifact-id }}`);
  assert.equal(
    desktopPackage.on.workflow_call.outputs.linux_package_id.value,
    '${{ jobs.package.outputs.linux_package_id }}'
  );

  assert.equal(full.permissions.actions, 'read');
  assert.equal(full.with.arm64_tests_only, true);
  assert.equal(verify.permissions.actions, 'read');
  const byArch = "matrix.arch == 'arm64' && inputs.package_arm64_id || inputs.package_x64_id";
  for (const [job, path, ids] of [
    ['verify', 'apps/desktop/dist', byArch],
    ['update-path', 'n', "inputs.packages_prebuilt && inputs.package_x64_id || ''"],
    ['container-smoke', 'pkg', `inputs.packages_prebuilt && (${byArch}) || ''`],
  ]) {
    const download = verify.jobs[job].steps.find(
      (step) => step.uses?.startsWith('actions/download-artifact@') && step.with?.path === path
    );
    assert.ok(download, `${job} must download the package it proves`);
    assert.equal(download.with['artifact-ids'], `\${{ ${ids} }}`, job);
    assert.equal(download.with['digest-mismatch'], 'error', job);
  }

  // The matrix of the tests job: the standalone lane keeps all six legs, the release's call the three arm64 ones.
  const matrix = verify.jobs.tests.strategy.matrix;
  const [, arm64Only, all] = /fromJSON\(inputs\.arm64_tests_only && '(.*?)' \|\| '(.*?)'\)/.exec(matrix);
  const testLegs = (value) => JSON.parse(value).include.map((leg) => `${leg.arch}-${leg.suite}-${leg.shard}`);
  const arm64Legs = ['arm64-root-1', 'arm64-desktop-1', 'arm64-desktop-2'];
  assert.deepEqual(testLegs(arm64Only), arm64Legs);
  assert.deepEqual(testLegs(all), ['x64-root-1', 'x64-desktop-1', 'x64-desktop-2', ...arm64Legs]);
  assert.equal(verify.on.workflow_call.inputs.arm64_tests_only.default, false);
});

test('release: the process-tree helper is built beside mixdogd and the packagers take it', () => {
  const build = load('mixdogd-build.yml').jobs.build;
  const upload = build.steps.find((step) => step.with?.name === 'treerun-${{ matrix.target }}');
  assert.match(upload.uses, /^actions\/upload-artifact@/);
  assert.match(JSON.stringify(build.steps), /scripts\/rust-core\/tree-helper\/Cargo\.toml/);
  const container = new URL('../apps/desktop/scripts/linux-build-core-old-glibc.sh', import.meta.url);
  assert.match(readFileSync(container, 'utf8'), /rust-core\/tree-helper\/Cargo\.toml/);
  const pack = JSON.stringify(parse(read('desktop-package.yml')).jobs.package.steps);
  assert.doesNotMatch(pack, /cargo build --release --locked --manifest-path scripts\/rust-core\/tree-helper/);
  assert.match(pack, /treerun-\$\{\{ steps\.helper\.outputs\.target \}\}/);
  assert.doesNotMatch(pack, /wait-for-artifact/, 'the packagers start after their producers, they do not poll');
  const serverCores = JSON.stringify(load('server-cores-build.yml').jobs['server-cores'].steps);
  assert.doesNotMatch(serverCores, /wait-for-artifact/, 'server-cores starts after the Unix builds, it does not poll');
  assert.doesNotMatch(serverCores, /pc-windows/);  // Only the x86_64 relay is built and used.
  const include = Object.values(load('mixdogd-build.yml').jobs).flatMap((job) => job.strategy?.matrix.include ?? []);
  assert.deepEqual(
    include.filter((leg) => leg.relay).map((leg) => leg.target),
    ['x86_64-unknown-linux-gnu']
  );
});

test('Linux verification never destroys adopted bundles by calling the restaging package script', () => {
  for (const name of ['verify', 'build-next']) {
    const steps = verify.jobs[name].steps;
    assert.ok(steps.some((step) => String(step.run || '').includes('stage-core.mjs --server-cores=server-cores-in')));
    assert.ok(steps.some((step) => String(step.run || '').includes('electron-builder --linux')));
    assert.ok(!steps.some((step) => /npm run build:linux/.test(step.run || '')));
  }
  const steps = verify.jobs.verify.steps;
  const packageStep = steps.find((step) => step.name === 'Build Linux package');
  assert.equal(packageStep.if, '${{ !inputs.packages_prebuilt }}');
  const download = steps.find((step) => step.name === 'Download the release packages under verification');
  assert.equal(download.if, '${{ inputs.packages_prebuilt }}');
  const prove = steps.findIndex((step) => step.run?.includes('linux-verify-package.sh apps/desktop/dist'));
  assert.ok(steps.indexOf(download) < prove, 'the adopted package must be in dist before the proof');
  const upload = steps.find((step) => step.name === 'Upload AppImage, .deb and update feed');
  assert.equal(upload.if, '${{ always() && !inputs.packages_prebuilt }}');
});
