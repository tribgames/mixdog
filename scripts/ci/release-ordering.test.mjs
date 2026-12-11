// The release's order is scheduler dependencies, not runners that poll: a job that reads another's artifacts `needs` it
// (48357130516: two jobs held 81:19 hosted runner-minutes waiting), and the app's refs move only once the hidden draft
// holds the whole release.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import { parse } from 'yaml';

const load = (name) => parse(readFileSync(new URL(`../../.github/workflows/${name}`, import.meta.url), 'utf8'));
const release = load('release.yml');
const build = load('mixdogd-build.yml');
const needsOf = (job) => [job?.needs ?? []].flat();
const ancestors = (jobs, name, seen = new Set()) => {
  for (const dep of needsOf(jobs[name]))
    if (!seen.has(dep)) {
      seen.add(dep);
      ancestors(jobs, dep, seen);
    }
  return seen;
};

/** The targets a call of mixdogd-build.yml builds: each job its `platforms` input lets run, with its matrix. */
function targetsOf(platforms) {
  return Object.values(build.jobs)
    .filter((job) => job.strategy?.matrix?.include)
    .filter((job) => {
      const gate = /inputs\.platforms != '(\w+)'/.exec(job.if ?? '');
      assert.ok(gate, 'every build job is selected by the platforms input');
      return platforms !== gate[1];
    })
    .flatMap((job) => job.strategy.matrix.include.map((leg) => leg.target))
    .sort();
}
const UNIX = ['aarch64-apple-darwin', 'aarch64-unknown-linux-gnu', 'x86_64-apple-darwin', 'x86_64-unknown-linux-gnu'];

test('no job of the release holds a runner to poll for another job’s artifacts', () => {
  for (const name of ['release.yml', 'server-cores-build.yml', 'mixdogd-build.yml'])
    for (const [job, body] of Object.entries(load(name).jobs))
      for (const step of body.steps ?? [])
        assert.doesNotMatch(step.run ?? '', /wait-for-artifact\.sh/, `${name} ${job} polls for an artifact`);
});

test('the Unix programs are one call of their own, which the server bundles and the relay need', () => {
  const callOf = (platforms) =>
    Object.entries(release.jobs).find(
      ([, job]) => job.uses === './.github/workflows/mixdogd-build.yml' && (job.with?.platforms ?? 'all') === platforms
    )?.[0];
  const unix = callOf('unix');
  const windows = callOf('windows');
  assert.ok(unix && windows, 'release.yml calls the build once for the Unix legs and once for Windows');
  assert.deepEqual(targetsOf('unix'), UNIX);
  assert.deepEqual(targetsOf('windows'), ['x86_64-pc-windows-msvc']);
  assert.deepEqual(targetsOf('all'), [...UNIX, 'x86_64-pc-windows-msvc'].sort(), 'other callers still build every leg');
  for (const job of ['server-cores', 'stage-relay']) {
    assert.ok(needsOf(release.jobs[job]).includes(unix), `${job} needs the Unix call`);
    assert.ok(!ancestors(release.jobs, job).has(windows), `${job} never waits for the Windows build`);
  }
  // every reader of a program of the run needs the call that built it
  assert.ok(needsOf(release.jobs['desktop-windows']).includes(windows));
  for (const call of [unix, windows]) assert.ok(needsOf(release.jobs['pack-npm']).includes(call));
  for (const job of ['desktop-darwin-arm64', 'desktop-darwin-x64', 'desktop-linux-x64', 'desktop-linux-arm64'])
    assert.ok(ancestors(release.jobs, job).has(unix), job);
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
    'linux-verify-full',
    'validate',
  ])
    assert.ok(before.has(job), `push-release-refs waits for ${job}`);
  const steps = release.jobs['seal-release'].steps;
  const at = (pattern) => steps.findIndex((step) => pattern.test(step.run ?? ''));
  const feed = at(/upload-release-assets\.sh latest-mac\.yml/);
  const archives = at(/publish-npm\.mjs upload-runtime /);
  const verify = at(/release-assets\.mjs verify-desktop/);
  assert.ok(feed >= 0 && archives >= 0 && feed < verify && archives < verify, 'the feed and the archives are in the draft it verifies');
  assert.ok(!ancestors(release.jobs, 'seal-release').has('push-release-refs'));
});

test('a macOS package transfers beside its smoke, and takes its asset names only once the smoke passed', () => {
  const step = load('desktop-package.yml').jobs.package.steps.find((s) => s.id === 'mac-assets');
  const run = step.run;
  const at = (pattern) => run.search(pattern);
  const stage = at(/node scripts\/ci\/release-assets\.mjs stage "\$\{assets\[@\]\}" &/);
  const smoke = at(/smoke-mixdogd\.mjs/);
  const checked = at(/test "\$smoke_status" -eq 0 \|\| exit 1/);
  const promote = at(/node scripts\/ci\/release-assets\.mjs promote "\$\{assets\[@\]\}"/);
  assert.ok(stage >= 0 && stage < smoke, 'the transfer starts before the smoke');
  assert.ok(smoke < checked && checked < promote, 'the names are taken after the smoke passed');
  assert.doesNotMatch(run, /upload-release-assets\.sh/, 'nothing is uploaded under the asset names beside the smoke');
});

test('the job that pushes the refs reads the complete draft itself, right before the push', () => {
  // A retry of failed jobs reuses a successful seal-release: only a check in this job sees the draft as it is at the push.
  const job = release.jobs['push-release-refs'];
  const at = (pattern) => job.steps.findIndex((step) => pattern.test(step.run ?? ''));
  const verify = at(/^\s*node scripts\/ci\/release-assets\.mjs verify-desktop$/m);
  const push = at(/git push --atomic/);
  assert.ok(verify >= 0 && verify < push, 'the draft is verified before the push');
  assert.equal(job.steps[verify].if, undefined, 'a rehearsal verifies its draft too');
  assert.ok(!job.steps.slice(verify + 1, push).some((step) => step.uses || /release-assets|upload/.test(step.run ?? '')));
  const env = job.steps[verify].env;
  const records = readFileSync(new URL('./release-assets.mjs', import.meta.url), 'utf8');
  const keys = /const desktopRecords = \(\) => \[\s*\.\.\.\[([\s\S]*?)\]/.exec(records)[1].match(/'[A-Z0-9_]+'/g);
  for (const key of [...keys.map((k) => k.slice(1, -1)), 'SERVER_BUNDLES_MANIFEST', 'RELEASE_ID', 'RELEASE_TAG', 'RELEASE_VERSION'])
    assert.ok(env[key], `the verification reads ${key}`);
  // a job's outputs reach only the jobs that need it directly
  for (const value of Object.values(env))
    for (const [, dep] of String(value).matchAll(/needs\.([\w-]+)\.outputs/g))
      assert.ok(needsOf(job).includes(dep), `push-release-refs needs ${dep} directly`);
});
