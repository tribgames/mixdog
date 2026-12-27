import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { parse as parseYaml } from 'yaml';

import { latestMobileTag, nextMobileVersion, planMobileRelease, resolveAndroidLink } from './mobile-release.mjs';

const TAGS = ['mobile-v0.1.9', 'mobile-v0.1.12', 'mobile-v0.1.10', 'v1.1.1', 'mobile-v0.1.x', ''];

test('the next mobile version continues from the newest mobile-v* tag by semver', () => {
  assert.equal(latestMobileTag(TAGS), 'mobile-v0.1.12');
  assert.equal(latestMobileTag(['v1.0.0']), null);
  assert.equal(nextMobileVersion('mobile-v0.1.12'), '0.1.13');
  assert.equal(nextMobileVersion('mobile-v0.1.12', 'minor'), '0.2.0');
  assert.throws(() => nextMobileVersion('mobile-v0.1.12', 'major'), /invalid mobile version bump/);
  assert.throws(() => nextMobileVersion('v0.1.12'), /invalid mobile release tag/);
});

test('auto releases only when mobile sources changed; force and skip override', () => {
  const seen = [];
  const plan = (mode, changed, bump) =>
    planMobileRelease({
      mode,
      bump,
      tags: TAGS,
      changedSince: (tag) => {
        seen.push(tag);
        return changed;
      },
    });
  assert.deepEqual(plan('auto', true), {
    release: true,
    version: '0.1.13',
    tag: 'mobile-v0.1.13',
    base: 'mobile-v0.1.12',
    reason: 'mobile sources changed since mobile-v0.1.12',
  });
  assert.deepEqual(seen, ['mobile-v0.1.12']);
  assert.equal(plan('auto', false).release, false);
  assert.equal(plan('auto', false).version, '');
  assert.equal(plan('force', false).tag, 'mobile-v0.1.13');
  assert.equal(plan('force', false, 'minor').tag, 'mobile-v0.2.0');
  assert.equal(plan('skip', true).release, false);
  assert.throws(() => plan('sometimes', true), /invalid mobile mode/);
  // Without a tag to continue from, nothing is guessed (it could overwrite a
  // published release).
  assert.equal(planMobileRelease({ mode: 'force', tags: [], changedSince: () => true }).release, false);
});

const release = (tag, { draft = false, apk = true } = {}) => ({
  tag_name: tag,
  draft,
  html_url: `https://github.com/o/r/releases/tag/${tag}`,
  assets: apk ? [{ name: `Mixdog-${tag}.apk`, browser_download_url: `https://dl/${tag}.apk` }] : [],
});

function fakeGitHub(releases, broken = new Set()) {
  const calls = [];
  const fetchImpl = async (url, options = {}) => {
    calls.push([options.method || 'GET', url]);
    if (url.startsWith('https://api.github.com/repos/o/r/releases?')) {
      const page = Number(new URL(url).searchParams.get('page'));
      return { ok: true, status: 200, json: async () => (page === 1 ? releases : []) };
    }
    const ok = !broken.has(url);
    return { ok, status: ok ? 200 : 404 };
  };
  return { fetchImpl, calls };
}

test('the relay links the newest release whose APK downloads, else the releases list', async () => {
  const releases = [release('mobile-v0.1.12'), release('mobile-v0.1.13'), release('mobile-v0.1.14', { draft: true })];
  const options = { repository: 'o/r', attempts: 2, delayMs: 0 };
  const warn = console.warn;
  console.warn = () => {};
  try {
    assert.deepEqual(await resolveAndroidLink({ ...options, ...fakeGitHub(releases) }), {
      url: 'https://dl/mobile-v0.1.13.apk',
      tag: 'mobile-v0.1.13',
    });
    const missing = fakeGitHub(releases, new Set(['https://dl/mobile-v0.1.13.apk']));
    assert.equal((await resolveAndroidLink({ ...options, ...missing })).tag, 'mobile-v0.1.12');
    assert.equal(missing.calls.filter(([, url]) => url === 'https://dl/mobile-v0.1.13.apk').length, 2);
    assert.deepEqual(await resolveAndroidLink({ ...options, ...fakeGitHub([release('v1.0.0')]) }), {
      url: 'https://github.com/o/r/releases',
      tag: '',
    });
    // The post-publish check accepts only the exact release it published.
    assert.equal(
      (await resolveAndroidLink({ ...options, requiredTag: 'mobile-v0.1.12', ...fakeGitHub(releases) })).tag,
      'mobile-v0.1.12'
    );
    await assert.rejects(
      resolveAndroidLink({ ...options, requiredTag: 'mobile-v0.1.14', ...fakeGitHub(releases) }),
      /mobile-v0\.1\.14 is not a published release with a downloadable APK/
    );
    await assert.rejects(resolveAndroidLink({ ...options, repository: 'o/r/../x', ...fakeGitHub(releases) }));
  } finally {
    console.warn = warn;
  }
});

// Inspect the checked-in workflow graph without publishing an APK or uploading to TestFlight.
const workflow = (name) => parseYaml(readFileSync(new URL(`../.github/workflows/${name}`, import.meta.url), 'utf8'));

test('Release builds Android beside the desktop, publishes it after the desktop and gives the relay the resolved APK link', () => {
  const release = workflow('release.yml');
  const androidJob = release.jobs['mobile-android'];
  assert.equal(androidJob.uses, './.github/workflows/mobile-android.yml');
  assert.deepEqual(androidJob.needs, ['identity'], 'the APK is built and signed while the desktop packages build');
  assert.equal(androidJob.permissions.contents, 'read');
  assert.equal(androidJob.if, "${{ inputs.mobile_version != '' }}");
  const publishAndroid = release.jobs['publish-mobile-android'];
  for (const job of ['coverage-gate', 'push-release-refs', 'publish', 'mobile-android'])
    assert.ok(publishAndroid.needs.includes(job), `nothing of Android is public before ${job}`);
  assert.equal(publishAndroid.if, "${{ !inputs.rehearsal && inputs.mobile_version != '' }}");
  const download = publishAndroid.steps.find((step) => step.uses?.startsWith('actions/download-artifact@'));
  assert.equal(download.with.name, 'Mixdog-${{ inputs.mobile_version }}-apk');
  assert.equal(androidJob.with.version, '${{ inputs.mobile_version }}');
  assert.equal(androidJob.with.ref, '${{ inputs.ref }}');
  assert.deepEqual(Object.keys(androidJob.secrets).sort(), [
    'ANDROID_KEYSTORE_B64',
    'ANDROID_KEYSTORE_PASSWORD',
    'ANDROID_KEY_ALIAS',
    'ANDROID_KEY_PASSWORD',
    'FIREBASE_GOOGLE_SERVICES_JSON_B64',
  ]);
  const link = release.jobs['android-link'];
  assert.deepEqual(link.needs, ['publish-mobile-android']);
  assert.equal(link.if, '${{ !cancelled() }}', 'resolve a working APK link even if Android fails or is skipped');
  assert.equal(link.outputs.url, '${{ steps.link.outputs.url }}');
  assert.match(link.steps.find((step) => step.id === 'link').run, /^ *node scripts\/mobile-release\.mjs link$/m);
  for (const job of ['mobile-android', 'publish-mobile-android'])
    assert.ok(!release.jobs.publish.needs.includes(job), 'the desktop publish never waits for Android');
  const relay = release.jobs['deploy-relay'];
  assert.deepEqual(relay.needs, ['publish', 'stage-relay', 'android-link']);
  assert.match(relay.if, /needs\.android-link\.result == 'success'/);
  assert.deepEqual(relay.permissions, { contents: 'read' });
  const checkoutIndex = relay.steps.findIndex((step) => step.uses?.startsWith('actions/checkout@'));
  const downloadIndex = relay.steps.findIndex((step) => step.uses?.startsWith('actions/download-artifact@'));
  assert.ok(
    checkoutIndex >= 0 && checkoutIndex < downloadIndex,
    'checks out only the deploy script before staging apps/relay'
  );
  const checkoutStep = relay.steps[checkoutIndex];
  assert.equal(checkoutStep.with.ref, '${{ inputs.ref }}');
  assert.equal(checkoutStep.with['persist-credentials'], false);
  assert.equal(checkoutStep.with['sparse-checkout-cone-mode'], false);
  assert.equal(checkoutStep.with['sparse-checkout'], '/scripts/ci/deploy-production-relay.sh');
  const deployStep = relay.steps.find((step) => step.name === 'Atomically deploy and verify production');
  assert.equal(deployStep.env.ANDROID_URL, '${{ needs.android-link.outputs.url }}');
  assert.equal(deployStep.run.trim(), 'bash scripts/ci/deploy-production-relay.sh');
  const deployScript = readFileSync(new URL('./ci/deploy-production-relay.sh', import.meta.url), 'utf8');
  assert.match(
    deployScript,
    /deploy-release\.sh' '\$RELAY_DOMAIN' '\$RELEASE_TAG' '\$DESKTOP_VERSION' '\$ANDROID_URL'/
  );
});
