import assert from 'node:assert/strict';
import test from 'node:test';

import { selectLatestAppRelease } from './release-guard.mjs';
import { buildArgs, publishAssetRelease } from './publish-asset-release.mjs';

const release = (tag_name, extra = {}) => ({ tag_name, draft: false, prerelease: false, ...extra });

test('drafts, prereleases and non-app tags are never selected', () => {
  const releases = [
    release('v0.11.0', { draft: true }),
    release('v0.12.0', { prerelease: true }),
    release('mobile-v9.0.0'),
    release('effort-judge-v6'),
    release('graph-v99.0.0'),
    release('v1.2.3-beta.1'),
    release('v1.2'),
    release('v0.9.0'),
  ];
  assert.equal(selectLatestAppRelease(releases).tag_name, 'v0.9.0');
  assert.equal(selectLatestAppRelease(releases.slice(0, 7)), null);
});

test('asset releases are always created or published with --latest=false', () => {
  assert.deepEqual(buildArgs('create', 'mobile-v1.0.0', ['--draft', 'a.apk'], 'o/r'), [
    'release',
    'create',
    'mobile-v1.0.0',
    '--draft',
    'a.apk',
    '--repo',
    'o/r',
    '--latest=false',
  ]);
  assert.deepEqual(buildArgs('publish', 'spawn-v1.0.0', [], 'o/r'), [
    'release',
    'edit',
    'spawn-v1.0.0',
    '--repo',
    'o/r',
    '--draft=false',
    '--latest=false',
  ]);
  assert.throws(() => buildArgs('create', 'v1.0.0', [], 'o/r'), /app release tag/);
  assert.throws(() => buildArgs('create', 'spawn-v1.0.0', ['--latest'], 'o/r'), /do not pass it/);
  assert.throws(() => buildArgs('create', 'spawn-v1.0.0', ['--latest=true'], 'o/r'), /do not pass it/);
});

test('publishing an asset release fails when Latest moved', () => {
  const run = (latestAfter) => {
    const calls = [];
    let latest = 'v1.0.0';
    const fn = (args) => {
      calls.push(args);
      if (args[0] === 'api') return `${latest}\n`;
      latest = latestAfter;
      return '';
    };
    return { fn, calls };
  };
  const stable = run('v1.0.0');
  assert.equal(publishAssetRelease({ action: 'publish', tag: 'graph-v1.0.0', repo: 'o/r', run: stable.fn }), 'v1.0.0');
  assert.equal(stable.calls.filter((args) => args[0] === 'release').length, 1);
  const moved = run('graph-v1.0.0');
  assert.throws(
    () => publishAssetRelease({ action: 'publish', tag: 'graph-v1.0.0', repo: 'o/r', run: moved.fn }),
    /Latest moved from v1\.0\.0 to graph-v1\.0\.0/
  );
});
