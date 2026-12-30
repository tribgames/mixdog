import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { parse } from 'yaml';

import { DESKTOP_ASSET_NAMES } from './ci/release-assets.mjs';
import { ASSET_CONTRACT, checkAssetSet, checkFeed, checkLatest } from './post-release-check.mjs';

const VERSION = '1.2.3';
const sha = (name) => createHash('sha512').update(name).digest('base64');
const SIZE = 100;
const asset = (name, extra = {}) => ({ name, size: SIZE, state: 'uploaded', ...extra });
const assets = ASSET_CONTRACT.map((name) => asset(name));
const hashAsset = async (a) => sha(a.name);

function macFeed({ version = VERSION, sha512 = sha, size = SIZE, omit = [], top = 'mixdog-desktop-mac-x64.zip' } = {}) {
  const names = [
    'mixdog-desktop-mac-arm64.zip',
    'mixdog-desktop-mac-arm64.dmg',
    'mixdog-desktop-mac-x64.zip',
    'mixdog-desktop-mac-x64.dmg',
  ].filter((name) => !omit.includes(name));
  return [
    `version: ${version}`,
    'files:',
    ...names.flatMap((name) => [`  - url: ${name}`, `    sha512: ${sha512(name)}`, `    size: ${size}`]),
    `path: ${top}`,
    `sha512: ${sha(top)}`,
    "releaseDate: '2025-01-01T00:00:00.000Z'",
    '',
  ].join('\n');
}
const MAC_ZIPS = ['mixdog-desktop-mac-arm64.zip', 'mixdog-desktop-mac-x64.zip'];
const checkMac = (text, overrides = {}) =>
  checkFeed({
    text,
    label: 'latest-mac.yml',
    version: VERSION,
    assets,
    hashAsset,
    requiredFiles: MAC_ZIPS,
    ...overrides,
  });

test('the asset contract matches the exact set release.yml verifies', () => {
  const { jobs } = parse(readFileSync(new URL('../.github/workflows/release.yml', import.meta.url), 'utf8'));
  // The draft is filled and verified (seal-release) before the refs move (push-release-refs), and published after.
  const sealed = jobs['seal-release'].steps;
  const verify = sealed.findIndex((step) => /^ *node scripts\/ci\/release-assets\.mjs verify-desktop$/m.test(step.run));
  const upload = sealed.findIndex((step) => /^ *node scripts\/ci\/publish-npm\.mjs upload-runtime /m.test(step.run));
  assert.ok(upload >= 0 && upload < verify, 'the runtime archives are in the draft before it is verified');
  assert.ok(
    [jobs['push-release-refs'].needs].flat().includes('seal-release'),
    'the refs move only once the draft is verified'
  );
  assert.ok([jobs.publish.needs].flat().includes('push-release-refs'), 'publication follows the refs');
  assert.ok(
    jobs.publish.steps.some((step) => /^ *node scripts\/ci\/release-assets\.mjs publish-desktop /m.test(step.run))
  );
  const publisher = jobs['publish-npm'];
  assert.ok(publisher.needs.includes('publish'), 'npm waits for the public GitHub release');
  const steps = publisher.steps;
  const reachable = steps.findIndex((step) => /^ *node scripts\/ci\/publish-npm\.mjs verify-public /m.test(step.run));
  const npm = steps.findIndex((step) => /^ *node scripts\/ci\/publish-npm\.mjs publish /m.test(step.run));
  // The package points at the archives: they are public, and download as it names them, before npm has it.
  assert.ok(
    reachable >= 0 && reachable < npm,
    'npm publishes only once the archives it names are publicly downloadable'
  );
  assert.deepEqual([...ASSET_CONTRACT].sort(), [...DESKTOP_ASSET_NAMES].sort());
});

test('Latest must be the new app tag', () => {
  assert.deepEqual(checkLatest('v1.2.3', 'v1.2.3'), []);
  assert.match(checkLatest('v1.2.3', 'mobile-v0.1.12')[0], /Latest is mobile-v0\.1\.12, expected v1\.2\.3/);
  assert.match(checkLatest('v1.2.3', null)[0], /Latest is none/);
});

test('the asset set must be complete, exact and uploaded', () => {
  assert.deepEqual(checkAssetSet(assets), []);
  assert.deepEqual(checkAssetSet(assets.filter((a) => a.name !== 'latest-mac.yml')), [
    'missing release asset latest-mac.yml',
  ]);
  assert.deepEqual(checkAssetSet([...assets, asset('extra.bin')]), ['unexpected release asset extra.bin']);
  assert.match(
    checkAssetSet(assets.map((a) => (a.name === 'latest.yml' ? { ...a, state: 'starter' } : a)))[0],
    /incomplete release asset latest\.yml/
  );
});

test('latest-mac.yml fails on version, missing zip, unknown file, size and sha512 mismatches', async () => {
  assert.match((await checkMac(macFeed({ version: '1.2.2' })))[0], /version 1\.2\.2, expected 1\.2\.3/);
  const noArm = await checkMac(macFeed({ omit: ['mixdog-desktop-mac-arm64.zip'] }));
  assert.deepEqual(noArm, ['latest-mac.yml: files[] does not list mixdog-desktop-mac-arm64.zip']);
  const missingAsset = await checkMac(macFeed(), {
    assets: assets.filter((a) => a.name !== 'mixdog-desktop-mac-x64.dmg'),
  });
  assert.deepEqual(missingAsset, ['latest-mac.yml: mixdog-desktop-mac-x64.dmg is not an uploaded asset']);
  const badSize = await checkMac(macFeed({ size: 99 }));
  assert.equal(badSize.length, 4);
  assert.match(badSize[0], /size 99 != uploaded 100/);
  const badHash = await checkMac(macFeed({ sha512: (name) => (name.endsWith('arm64.zip') ? 'stale==' : sha(name)) }));
  assert.deepEqual(badHash, ['latest-mac.yml: mixdog-desktop-mac-arm64.zip sha512 does not match the uploaded asset']);
  const badTop = await checkMac(macFeed({ top: 'mixdog-desktop-mac-x64.exe' }));
  assert.deepEqual(badTop, ['latest-mac.yml: path mixdog-desktop-mac-x64.exe is not listed in files[]']);
});
