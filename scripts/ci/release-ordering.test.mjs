// The release's order is scheduler dependencies, not runners that poll: a job that reads another's artifacts `needs` it
// (48357130516: two jobs held 81:19 hosted runner-minutes waiting), and the app's refs move only once the hidden draft
// holds the whole release.
// @test-input ../../.github/workflows/desktop-package.yml
// @test-input ../../apps/desktop/scripts/notarize-mac.cjs
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { isDeepStrictEqual } from 'node:util';

import { parse } from 'yaml';

const load = (name) => parse(readFileSync(new URL(`../../.github/workflows/${name}`, import.meta.url), 'utf8'));
// Runs `release-assets.mjs verify-desktop` against a stub `gh` and prints every environment variable it read.
const VERIFY_READS = `
import cp from 'node:child_process';
import { syncBuiltinESMExports } from 'node:module';
import { pathToFileURL } from 'node:url';
const script = ${JSON.stringify(fileURLToPath(new URL('./release-assets.mjs', import.meta.url)))};
const url = pathToFileURL(script).href;
const env = process.env;
const reads = new Set();
cp.execFileSync = (_cmd, args) =>
  args.some((arg) => arg.endsWith('/assets?per_page=100'))
    ? '[[]]'
    : JSON.stringify({ id: 1, tag_name: env.RELEASE_TAG, target_commitish: env.RELEASE_REF, draft: true, prerelease: false });
syncBuiltinESMExports();
process.env = new Proxy(env, {
  get: (target, key) => (typeof key === 'string' && new Error().stack.includes(url) && reads.add(key), target[key]),
});
process.argv = [process.argv[0], script, 'verify-desktop'];
try {
  await import(url);
} catch {}
process.stdout.write(JSON.stringify([...reads]));
`;
const release = load('release.yml');
const needsOf = (job) => [job?.needs ?? []].flat();
const ancestors = (jobs, name, seen = new Set()) => {
  for (const dep of needsOf(jobs[name]))
    if (!seen.has(dep)) {
      seen.add(dep);
      ancestors(jobs, dep, seen);
    }
  return seen;
};

test('no job of the release holds a runner to poll for another job’s artifacts', () => {
  for (const name of ['release.yml', 'release-gate.yml', 'server-cores-build.yml', 'mixdogd-build.yml'])
    for (const [job, body] of Object.entries(load(name).jobs))
      for (const step of body.steps ?? [])
        assert.doesNotMatch(step.run ?? '', /wait-for-artifact\.sh/, `${name} ${job} polls for an artifact`);
});

test('the relay and gate wait only for their programs, but publication waits for all platforms', () => {
  const calls = Object.entries(release.jobs).filter(([, job]) => job.uses === './.github/workflows/mixdogd-build.yml');
  const platformsBefore = (job) => {
    const before = ancestors(release.jobs, job);
    return calls
      .filter(([name]) => before.has(name))
      .map(([, call]) => call.with.platforms)
      .sort();
  };
  const unix = ['linux-x64', 'macos-arm64', 'unix-extra'];
  const all = [...unix, 'windows'];
  assert.equal(calls.length, all.length);
  assert.deepEqual(platformsBefore('stage-relay'), ['linux-x64']);
  // The gate's macOS core-real runs on the machine of the arm64 build and downloads that build (core-select.mjs REAL).
  assert.deepEqual(platformsBefore('coverage-gate'), ['linux-x64', 'macos-arm64']);
  assert.deepEqual(platformsBefore('server-cores'), unix);
  for (const job of ['desktop-windows', 'pack-npm', 'push-release-refs', 'publish'])
    assert.deepEqual(platformsBefore(job), all, job);
  for (const job of ['desktop-darwin-arm64', 'desktop-darwin-x64', 'desktop-linux-x64', 'desktop-linux-arm64'])
    assert.deepEqual(platformsBefore(job), unix, job);
});

test('the branch and the tag move only once the hidden draft holds the whole release', () => {
  const before = ancestors(release.jobs, 'push-release-refs');
  for (const job of [
    'seal-release',
    'desktop-windows',
    'desktop-darwin-arm64',
    'desktop-darwin-x64',
    'desktop-linux-x64',
    'desktop-linux-arm64',
    'server-bundle-assets',
    'pack-npm',
    'verify-npm-install',
    'linux-verify-tests',
    'linux-verify-full',
    'validate',
  ])
    assert.ok(before.has(job), `push-release-refs waits for ${job}`);
  const steps = release.jobs['seal-release'].steps;
  const at = (pattern) => steps.findIndex((step) => pattern.test(step.run ?? ''));
  const feed = at(/upload-release-assets\.sh latest-mac\.yml/);
  const archives = at(/publish-npm\.mjs upload-runtime /);
  const verify = at(/release-assets\.mjs verify-desktop/);
  assert.ok(
    feed >= 0 && archives >= 0 && feed < verify && archives < verify,
    'the feed and the archives are in the draft it verifies'
  );
  assert.ok(!ancestors(release.jobs, 'seal-release').has('push-release-refs'));
});

test('a package takes its asset names only once all of it arrived and, transferred beside its smoke, the smoke passed', () => {
  const { steps } = load('desktop-package.yml').jobs.package;
  for (const id of ['mac-assets', 'windows-assets']) {
    const { run } = steps.find((s) => s.id === id);
    const at = (pattern) => run.search(pattern);
    const stage = at(/node scripts\/ci\/release-assets\.mjs stage "\$\{assets\[@\]\}" &/);
    const smoke = at(/smoke-mixdogd\.mjs/);
    const checked = at(/test "\$smoke_status" -eq 0 \|\| exit 1/);
    const arrived = at(/test "\$upload_status" -eq 0 \|\| exit 1/);
    const promote = at(/node scripts\/ci\/release-assets\.mjs promote "\$\{assets\[@\]\}"/);
    assert.ok(stage >= 0 && stage < smoke, `${id}: the transfer starts before the smoke`);
    assert.ok(
      smoke < checked && checked < arrived && arrived < promote,
      `${id}: the names are taken after both passed`
    );
  }
  assert.match(
    steps.find((s) => s.name === 'Upload verified Linux asset to hidden draft').run,
    /^set -euo pipefail\n[\s\S]*\nnode scripts\/ci\/release-assets\.mjs stage ("\$asset" "\$deb" "\$feed")\nnode scripts\/ci\/release-assets\.mjs promote \1\n$/
  );
  for (const step of steps)
    assert.doesNotMatch(step.run ?? '', /upload-release-assets\.sh/, `${step.name} uploads under the asset names`);
});

// Job 161828559490: a sparse checkout the job before it left in the kept clone took .github/actions from a macOS build.
test('every job that can run on the project’s own runners forgets an earlier sparse checkout before its own, and none leaves a non-cone one', () => {
  const forget = load('mixdogd-build.yml').jobs.build.steps.find((step) =>
    /--unset-all core\.sparseCheckout/.test(step.run ?? '')
  );
  assert.equal(forget.if, "runner.environment == 'self-hosted'");
  const hosted = /^(?:(?:ubuntu|windows|macos)-[\w.-]+|xcode-27)$/;
  // The matrix of build-voice-runtime.yml's build is this file's.
  const voice = readFileSync(new URL('../voice-runtime-config.json', import.meta.url), 'utf8').matchAll(
    /"runner": "([^"]+)"/g
  );
  const hostedByPlan = [...voice].every(([, runner]) => hosted.test(runner)) ? ['build-voice-runtime.yml build'] : [];
  /** Whether every runner the job can name is known to be a hosted one. */
  const onlyHosted = (job) => {
    const on = job['runs-on'];
    if (typeof on !== 'string' || !on.includes('${{')) return hosted.test(on);
    const matrix = job.strategy?.matrix;
    const key = /^\$\{\{ matrix\.(\w+) \}\}$/.exec(on)?.[1];
    if (!key || !matrix || /\bneeds\./.test(JSON.stringify(matrix))) return false;
    const named =
      typeof matrix === 'string'
        ? [...matrix.matchAll(new RegExp(`"${key}":"([^"]+)"`, 'g'))].map(([, runner]) => runner)
        : [matrix[key] ?? [], (matrix.include ?? []).map((leg) => leg[key])].flat();
    return named.length > 0 && named.every((runner) => hosted.test(runner));
  };
  const onOwn = [];
  for (const file of readdirSync(new URL('../../.github/workflows/', import.meta.url)).filter((name) =>
    /\.ya?ml$/.test(name)
  ))
    for (const [name, job] of Object.entries(load(file).jobs)) {
      const label = `${file} ${name}`;
      const checkout = (job.steps ?? []).findIndex((step) => step.uses?.startsWith('actions/checkout@'));
      if (checkout < 0 || hostedByPlan.includes(label) || onlyHosted(job)) continue;
      onOwn.push(label);
      assert.ok(
        job.steps.slice(0, checkout).some((step) => isDeepStrictEqual(step, forget)),
        `${label} can run on an own runner: its checkout needs mixdogd-build.yml's step "${forget.name}" before it`
      );
      const given = job.steps[checkout].with ?? {};
      if (given['sparse-checkout-cone-mode'] === false)
        assert.match(given['sparse-checkout'], /^\$\{\{ runner\.environment == 'github-hosted' && /, label);
    }
  for (const label of [
    'release-gate.yml core-real',
    'linux-arm-push.yml core',
    'graph-release.yml build',
    'desktop-package.yml package',
  ])
    assert.ok(onOwn.includes(label), label);
});

test('the job that pushes the refs reads the complete draft itself, right before the push', () => {
  // A retry of failed jobs reuses a successful seal-release: only a check in this job sees the draft as it is at the push.
  const job = release.jobs['push-release-refs'];
  const at = (pattern) => job.steps.findIndex((step) => pattern.test(step.run ?? ''));
  const verify = at(/^\s*node scripts\/ci\/release-assets\.mjs verify-desktop$/m);
  const push = at(/git push --atomic/);
  assert.ok(verify >= 0 && verify < push, 'the draft is verified before the push');
  assert.equal(job.steps[verify].if, undefined, 'a rehearsal verifies its draft too');
  assert.ok(
    !job.steps.slice(verify + 1, push).some((step) => step.uses || /release-assets|upload/.test(step.run ?? ''))
  );
  const env = job.steps[verify].env;
  // The verifier runs on a stub draft with only this step's variables: each one it reads must be one the step sets.
  const stub = Object.fromEntries(Object.keys(env).map((key) => [key, '[]']));
  Object.assign(stub, { RELEASE_ID: '1', RELEASE_TAG: 'v0.0.0', RELEASE_REF: 'a'.repeat(40) });
  if (process.env.SystemRoot) stub.SystemRoot = process.env.SystemRoot;
  const child = spawnSync(process.execPath, ['--input-type=module', '-e', VERIFY_READS], {
    env: stub,
    encoding: 'utf8',
  });
  assert.equal(child.status, 0, child.stderr);
  const reads = JSON.parse(child.stdout);
  for (const key of reads.filter((key) => !key.startsWith('GITHUB_')))
    assert.ok(env[key], `the verification reads ${key}`);
  assert.ok(
    ['SERVER_BUNDLES_MANIFEST', 'RELEASE_VERSION'].every((key) => reads.includes(key)),
    'the verifier reached its records'
  );
  // a job's outputs reach only the jobs that need it directly
  for (const value of Object.values(env))
    for (const [, dep] of String(value).matchAll(/needs\.([\w-]+)\.outputs/g))
      assert.ok(needsOf(job).includes(dep), `push-release-refs needs ${dep} directly`);
});

test('Linux arm64 source tests run before Linux packaging or mixdogd completes', () => {
  const testsJob = release.jobs['linux-verify-tests'];
  const fullJob = release.jobs['linux-verify-full'];
  const shaGate = release.jobs['linux-verify-sha-gate'];
  assert.equal(testsJob.uses, './.github/workflows/linux-desktop-verify.yml');
  assert.equal(testsJob.with.tests_only, true);
  assert.equal(testsJob.with.arm64_tests_only, true);
  assert.equal(fullJob.with.skip_tests, true);
  const before = ancestors(release.jobs, 'linux-verify-tests');
  assert.ok(before.has('linux-native-tools-arm64'), 'linux-verify-tests needs its native tools');
  for (const blocked of [
    'linux-native-tools-x64',
    'desktop-linux-x64',
    'desktop-linux-arm64',
    'desktop-linux-x64-prepare',
    'desktop-linux-arm64-prepare',
    'mixdogd-linux-x64',
    'mixdogd-macos-arm64',
    'mixdogd-unix-extra',
    'mixdogd-windows',
    'server-cores',
  ])
    assert.ok(!before.has(blocked), `linux-verify-tests does not wait for ${blocked}`);
  for (const dep of ['linux-verify-tests', 'linux-verify-full'])
    assert.ok(needsOf(shaGate).includes(dep), `linux-verify-sha-gate needs ${dep}`);
});

test('publish-npm downloads only the npm tarball artifact into staged-npm/npm-tarballs', () => {
  const pack = release.jobs['pack-npm'];
  const pub = release.jobs['publish-npm'];
  assert.equal(pack.outputs.tarball_artifact_id, '${{ steps.tarball-only.outputs.artifact-id }}');
  const upload = pack.steps.find((s) => s.id === 'tarball-only');
  assert.equal(upload.with.path, 'npm-tarballs/*.tgz');
  const download = pub.steps.find(
    (s) =>
      s.uses?.startsWith('actions/download-artifact@') &&
      s.with?.['artifact-ids'] === '${{ needs.pack-npm.outputs.tarball_artifact_id }}'
  );
  assert.ok(download, 'publish-npm downloads tarball_artifact_id');
  assert.equal(download.with['digest-mismatch'], 'error');
  assert.equal(download.with.path, 'staged-npm/npm-tarballs');
});

test('macOS packages use separate native runners for Apple Silicon and Intel', () => {
  assert.equal(release.jobs['desktop-darwin-arm64'].with.runner, 'mixdog-m4-gate');
  assert.equal(release.jobs['desktop-darwin-x64-prepare'].with.runner, 'macos-15-intel');
  assert.equal(release.jobs['desktop-darwin-x64'].with.runner, 'macos-15-intel');
  assert.equal(load('desktop-package.yml').jobs.package['runs-on'], '${{ inputs.runner }}');
});

// Run 51484707385: a hosted Mac stayed unassigned until GitHub cancelled the job, and the deploy with it.
test('the macOS jobs of a release take the project’s own Mac while it is on, and a hosted one otherwise', () => {
  const runnerOf = (expression, context) =>
    new Function(
      'needs',
      'inputs',
      'matrix',
      'contains',
      'format',
      `return (${/^\$\{\{(.*)\}\}$/.exec(expression)[1]});`
    )(
      context.needs,
      context.inputs,
      context.matrix,
      (text, part) => String(text ?? '').includes(part),
      (template, value) => template.replace('{0}', value)
    );
  const graph = load('graph-release.yml').jobs;
  const signer = load('server-cores-build.yml').jobs['sign-darwin'];
  const install = release.jobs['verify-npm-install'];
  const runners = (online) => {
    const needs = { gate: { outputs: { own_runners: online } }, identity: { outputs: { own_runners: online } } };
    const legs = (job, key) =>
      job.strategy.matrix.include.map((matrix) => [matrix[key], runnerOf(job['runs-on'], { needs, matrix })]);
    return Object.fromEntries([
      ...legs(graph.build, 'pkey'),
      ...legs(install, 'key').map(([key, runner]) => [`install ${key}`, runner]),
      ['sign', runnerOf(signer['runs-on'], { needs, inputs: { online_runners: online } })],
    ]);
  };
  const hosted = {
    'win32-x64': 'windows-2022',
    'win32-arm64': 'windows-2022',
    'linux-x64': 'ubuntu-22.04',
    'linux-arm64': 'ubuntu-22.04-arm',
    'darwin-x64': 'macos-15',
    'darwin-arm64': 'macos-15',
    'install linux-arm64': 'ubuntu-22.04-arm',
    'install darwin-arm64': 'macos-15',
    'install win32-x64': 'windows-2022',
    sign: 'macos-15',
  };
  assert.deepEqual(runners(',,'), hosted);
  assert.deepEqual(runners(',mixdog-pc,mixdog-m4-build2,mixdog-m4-gate,'), {
    ...hosted,
    'darwin-x64': 'mixdog-m4-build2',
    'darwin-arm64': 'mixdog-m4-build2',
    'install darwin-arm64': 'mixdog-m4-build2',
    sign: 'mixdog-m4-gate',
  });
  assert.equal(graph.gate.outputs.own_runners, '${{ steps.own-runners.outputs.online }}');
  assert.equal(load('deploy.yml').jobs.graph.secrets.RUNNER_STATUS_TOKEN, '${{ secrets.RUNNER_STATUS_TOKEN }}');
  assert.equal(release.jobs['server-cores'].with.online_runners, '${{ needs.identity.outputs.own_runners }}');
  // The signer's runner is the app package's: two jobs that sign never share that user's keychain search list.
  assert.equal(release.jobs['desktop-darwin-arm64'].with.runner, 'mixdog-m4-gate');
  assert.ok(ancestors(release.jobs, 'desktop-darwin-arm64').has('server-cores'));
  // The project's own cargo registry is neither overwritten by the hosted runners' cache nor saved into it.
  for (const step of graph.build.steps.filter((step) => /^actions\/cache\//.test(step.uses ?? '')))
    assert.match(step.if, /^runner\.environment == 'github-hosted'/, step.name);
});

test('the Intel prepare job saves the node_modules its package job restores, as npm ci wrote it', () => {
  const { prepare, package: pack } = load('desktop-package.yml').jobs;
  const restore = (steps) => steps.find((step) => step.id === 'desktop-node-modules');
  assert.equal(restore(pack.steps).with.key, restore(prepare.steps).with.key);
  // The key holds the runner and the lockfile digest: only Intel packages of the same lockfile restore what Intel saved.
  assert.match(
    restore(prepare.steps).with.key,
    /\$\{\{ inputs\.runner \}\}.*\$\{\{ steps\.runtime-dependencies\.outputs\.npm_key \}\}/
  );
  const at = (name) => prepare.steps.findIndex((step) => step.name === name);
  const save = prepare.steps[at('Save desktop node_modules')];
  assert.ok(save.uses.startsWith('actions/cache/save@'));
  assert.equal(save.with.path, 'apps/desktop/node_modules');
  assert.equal(save.with.key, '${{ steps.desktop-node-modules.outputs.cache-primary-key }}');
  assert.equal(save.if, "inputs.runner == 'macos-15-intel' && steps.desktop-node-modules.outputs.cache-hit != 'true'");
  assert.ok(at('Install desktop dependencies') < at('Save desktop node_modules'));
  assert.ok(at('Save desktop node_modules') < at('Prepare platform runtime'));
});

test('macOS packaging overlaps npm ci with runtime staging after artifact downloads and keeps cleanup before verify', async (t) => {
  const steps = load('desktop-package.yml').jobs.package.steps;
  const mustIdx = (fn, label) => {
    const i = steps.findIndex(fn);
    assert.ok(i >= 0, `missing step: ${label}`);
    return i;
  };
  const reqId = mustIdx(
    (s) => s.name === 'Require the prepared runtime artifact ID',
    'Require the prepared runtime artifact ID'
  );
  const dlRt = mustIdx((s) => s.name === 'Download the prepared runtime', 'Download the prepared runtime');
  const macIn = mustIdx((s) => s.id === 'mac-inputs', 'mac-inputs');
  const selectOut = mustIdx((s) => s.id === 'package-output', 'package-output');
  const unixPkg = mustIdx((s) => s.id === 'unix-package', 'unix-package');
  const cleanup = mustIdx(
    (s) => s.name === 'Clean up macOS signing material and keychain search list',
    'Clean up macOS signing material and keychain search list'
  );
  const verifySig = mustIdx(
    (s) => s.name === 'Verify macOS signature and notarization',
    'Verify macOS signature and notarization'
  );
  const macAssets = mustIdx((s) => s.id === 'mac-assets', 'mac-assets');
  assert.ok(reqId < dlRt && dlRt < macIn);
  for (const name of ['Download common desktop output', 'Take the process-tree helper', 'Download the server manifest'])
    assert.ok(mustIdx((s) => s.name === name, name) < macIn, name);
  assert.ok(mustIdx((s) => s.uses === './.github/actions/stage-mixdogd', 'stage-mixdogd') < macIn);
  assert.ok(
    macIn < selectOut && selectOut < unixPkg && unixPkg < cleanup && cleanup < verifySig && cleanup < macAssets
  );
  assert.equal(steps[dlRt].with['artifact-ids'], '${{ inputs.prepared_runtime_id }}');
  assert.equal(steps[dlRt].with['digest-mismatch'], 'error');
  assert.equal(steps[macIn].if, "inputs.platform == 'darwin'");
  assert.doesNotMatch(JSON.stringify(steps[macIn]), /secrets\./);
  for (const name of [
    'Install desktop dependencies',
    'Unpack the prepared runtime',
    "Put the desktop install's ws where the core smoke runner resolves it",
    "Stage the cores (the app's own and the manifest of the server cores)",
  ])
    assert.match(String(steps[mustIdx((s) => s.name === name, name)].if ?? ''), /inputs\.platform != 'darwin'/, name);

  const bash =
    process.platform === 'win32' ? `${process.env.ProgramFiles || 'C:/Program Files'}/Git/bin/bash.exe` : 'bash';
  const rendered = steps[macIn].run.replaceAll('${{ inputs.arch }}', 'x64');
  assert.equal(spawnSync(bash, ['--noprofile', '--norc', '-n'], { input: rendered, encoding: 'utf8' }).status, 0);
  const runCase = (mode) =>
    new Promise((done, fail) => {
      const root = mkdtempSync(join(tmpdir(), `mixdog-mac-in-${mode}-`));
      t.after(() => rmSync(root, { recursive: true, force: true }));
      mkdirSync(join(root, 'apps/desktop'), { recursive: true });
      mkdirSync(join(root, 'runner-temp/prepared-runtime'), { recursive: true });
      writeFileSync(join(root, 'runner-temp/prepared-runtime/prepared-runtime.tar'), 'x');
      if (mode === 'hit') {
        mkdirSync(join(root, 'apps/desktop/node_modules/ws'), { recursive: true });
        writeFileSync(join(root, 'apps/desktop/node_modules/ws/index.js'), 'ok');
      }
      const child = spawn(bash, ['--noprofile', '--norc'], { cwd: root, stdio: ['pipe', 'pipe', 'pipe'] });
      let out = '';
      child.stdout.setEncoding('utf8').on('data', (d) => {
        out += d;
      });
      child.stderr.setEncoding('utf8').on('data', (d) => {
        out += d;
      });
      child.on('error', fail);
      child.on('close', (status) => done({ root, status, out }));
      child.stdin.end(`
        export RUNNER_TEMP="$PWD/runner-temp" DESKTOP_NODE_MODULES_HIT="${mode === 'hit' ? 'true' : 'false'}"
        FIX="$PWD/fix"; mkdir -p "$FIX"
        sleep() { echo "$1" >> "$FIX/sleeps"; }
        wait_for() { local i=0; while [ ! -f "$1" ] && [ "$i" -lt 250 ]; do command sleep 0.02; i=$((i + 1)); done; [ -f "$1" ]; }
        npm() {
          touch "$FIX/npm-ran"
          [ "${mode}" != "miss" ] || { wait_for "$FIX/stage-started" || return 9; touch "$FIX/npm-saw-stage"; }
          [ "${mode}" != "tar-fail" ] || wait_for "$FIX/joined" || return 9
          if [ "${mode}" = "npm-fail" ]; then touch "$FIX/npm-done"; return 1; fi
          mkdir -p node_modules/ws && : > node_modules/ws/index.js
          touch "$FIX/npm-done"
        }
        wait() { touch "$FIX/joined"; builtin wait "$@"; }
        tar() { [ "${mode}" != "tar-fail" ] || return 2; mkdir -p apps/desktop/.runtime; touch "$FIX/tar-done"; }
        node() {
          [ -f "$FIX/tar-done" ] || return 8
          touch "$FIX/stage-started"
          [ "${mode}" != "miss" ] || { wait_for "$FIX/npm-ran" || return 7; touch "$FIX/stage-saw-npm"; }
        }
        ${rendered}
      `);
    });
  const [miss, hit, tarFail, npmFail] = await Promise.all(['miss', 'hit', 'tar-fail', 'npm-fail'].map(runCase));
  assert.equal(miss.status, 0, miss.out);
  assert.ok(existsSync(join(miss.root, 'fix/npm-saw-stage')) && existsSync(join(miss.root, 'fix/stage-saw-npm')));
  assert.ok(existsSync(join(miss.root, 'node_modules/ws/index.js')));
  assert.equal(hit.status, 0, hit.out);
  assert.equal(existsSync(join(hit.root, 'fix/npm-ran')), false);
  assert.ok(existsSync(join(hit.root, 'node_modules/ws/index.js')));
  assert.equal(tarFail.status, 1, tarFail.out);
  assert.equal(existsSync(join(tarFail.root, 'fix/stage-started')), false);
  assert.ok(existsSync(join(tarFail.root, 'fix/npm-done')));
  assert.equal(existsSync(join(tarFail.root, 'node_modules/ws')), false);
  assert.equal(npmFail.status, 1, npmFail.out);
  assert.deepEqual(readFileSync(join(npmFail.root, 'fix/sleeps'), 'utf8').trim().split(/\r?\n/), ['10', '20', '30']);
  assert.equal(existsSync(join(npmFail.root, 'node_modules/ws')), false);
});

test('notarize-mac reports archive, notarize, and staple timings and keeps retry, rejection, skip, and secret hygiene', () => {
  const script = JSON.stringify(fileURLToPath(new URL('../../apps/desktop/scripts/notarize-mac.cjs', import.meta.url)));
  const secrets = {
    APPLE_API_KEY: '/tmp/secret-key.p8',
    APPLE_API_KEY_ID: 'SECRETKID',
    APPLE_API_ISSUER: 'secret-issuer',
  };
  const probe = (mode, env = secrets) => {
    const code = `
      const cp = require('node:child_process');
      let now = 0, staples = 0; const calls = [];
      performance.now = () => now;
      global.setTimeout = (fn, ms) => { now += ms; fn(); };
      cp.spawnSync = (cmd, args) => {
        calls.push(cmd + ' ' + args[0] + (cmd === 'xcrun' ? ' ' + args[1] : ''));
        if (cmd === 'ditto') { now += 10; return { status: 0 }; }
        if (cmd === 'rm') return { status: 0 };
        if (args[1] === 'submit') {
          now += 20;
          if (${JSON.stringify(mode)} === 'submit-fail') return { status: 1, stderr: 'bad\\n' };
          return { status: 0, stdout: JSON.stringify({ id: 'sub-1', status: ${JSON.stringify(mode)} === 'rejected' ? 'Invalid' : 'Accepted' }) };
        }
        if (args[1] === 'log') return { status: 0 };
        if (args[0] === 'stapler') {
          now += 5;
          if (${JSON.stringify(mode)} === 'staple-65') return { status: 65 };
          return { status: ++staples === 1 ? 68 : 0 };
        }
        throw new Error('unexpected ' + cmd);
      };
      const notarize = require(${script});
      const ctx = { electronPlatformName: 'darwin', appOutDir: '/tmp/mac', packager: { appInfo: { productFilename: 'Mixdog' } } };
      (async () => {
        try {
          if (${JSON.stringify(mode)} === 'skip') { await notarize({ ...ctx, electronPlatformName: 'linux' }); await notarize(ctx); }
          else await notarize(ctx);
          console.log('RESULT:' + JSON.stringify({ ok: true, calls }));
        } catch (e) { console.log('RESULT:' + JSON.stringify({ ok: false, msg: e.message, calls })); }
      })();
    `;
    const run = spawnSync(process.execPath, ['-e', code], {
      env: { ...env, ...(process.env.SystemRoot ? { SystemRoot: process.env.SystemRoot } : {}) },
      encoding: 'utf8',
    });
    assert.equal(run.status, 0, run.stderr);
    const out = run.stdout + run.stderr;
    for (const v of Object.values(secrets)) assert.equal(out.includes(v), false, 'secret leaked');
    return { out, result: JSON.parse(run.stdout.match(/^RESULT:(.*)$/m)[1]) };
  };
  const ok = probe('ok');
  assert.equal(ok.result.ok, true);
  assert.match(ok.out, /\[notarize-mac\] archive: 10ms/);
  assert.match(ok.out, /\[notarize-mac\] notarize: 20ms \(Accepted\)/);
  assert.match(ok.out, /\[notarize-mac\] staple: 30010ms \(attempts=2\)/);
  assert.deepEqual(ok.result.calls, [
    'ditto -c',
    'xcrun notarytool submit',
    'rm -f',
    'xcrun stapler staple',
    'xcrun stapler staple',
  ]);
  const rej = probe('rejected');
  assert.match(rej.result.msg, /notarization sub-1 ended as Invalid/);
  assert.ok(rej.result.calls.includes('xcrun notarytool log') && rej.result.calls.includes('rm -f'));
  assert.match(rej.out, /\[notarize-mac\] notarize: 20ms \(Invalid\)/);
  const fail = probe('submit-fail');
  assert.equal(fail.result.msg, 'xcrun notarytool failed with code 1');
  assert.match(fail.out, /\[notarize-mac\] archive: 10ms/);
  assert.match(fail.out, /\[notarize-mac\] notarize: 20ms$/m);
  const s65 = probe('staple-65');
  assert.equal(s65.result.msg, 'stapler staple failed with code 65 (attempt 1)');
  assert.match(s65.out, /\[notarize-mac\] staple: 5ms \(attempts=1\)/);
  assert.deepEqual(probe('skip', {}).result, { ok: true, calls: [] });
});
