import assert from 'node:assert/strict';
import test from 'node:test';

import { compareShippedVersions, lockKeyForPackageJson } from './verify-runtime-dependency-versions.mjs';

test('lockKeyForPackageJson maps installed package manifests to lock keys', () => {
  assert.equal(lockKeyForPackageJson('/node_modules/zod/package.json'), 'node_modules/zod');
  assert.equal(lockKeyForPackageJson('node_modules\\@scope\\pkg\\package.json'), 'node_modules/@scope/pkg');
  assert.equal(
    lockKeyForPackageJson('/node_modules/a/node_modules/@s/b/package.json'),
    'node_modules/a/node_modules/@s/b'
  );
  assert.equal(lockKeyForPackageJson('/package.json'), null);
  assert.equal(lockKeyForPackageJson('/node_modules/zod/dist/package.json'), null);
  assert.equal(lockKeyForPackageJson('/node_modules/mixdog/src/defaults/skills/x/package.json'), null);
  assert.equal(lockKeyForPackageJson('/node_modules/zod/README.md'), null);
});

const lockPackages = {
  '': { name: 'mixdog', version: '1.3.2' },
  'node_modules/zod': { version: '3.25.76' },
  'node_modules/@scope/pkg': { version: '2.0.0' },
  'node_modules/a/node_modules/zod': { version: '3.0.0' },
};

test('compareShippedVersions lists every drifted, unlocked and stale-root package', () => {
  const shipped = [
    { key: 'node_modules/zod', version: '3.25.0', source: 'runtime.asar' },
    { key: 'node_modules/@scope/pkg', version: '1.0.0', source: 'runtime.asar.unpacked' },
    { key: 'node_modules/extra', version: '1.0.0', source: 'runtime.asar' },
    { key: 'node_modules/mixdog', version: '1.3.1', source: 'runtime.asar' },
  ];
  const mismatches = compareShippedVersions({ lockPackages, shipped });
  assert.equal(mismatches.length, 4);
  assert.match(mismatches[0], /node_modules\/zod: shipped 3\.25\.0, lockfile 3\.25\.76 \(runtime\.asar\)/);
  assert.match(mismatches[1], /@scope\/pkg: shipped 1\.0\.0, lockfile 2\.0\.0 \(runtime\.asar\.unpacked\)/);
  assert.match(mismatches[2], /node_modules\/extra: .*absent from the lockfile/);
  assert.match(mismatches[3], /node_modules\/mixdog: shipped 1\.3\.1, lockfile 1\.3\.2/);
});

test('compareShippedVersions resolves linked lock entries to their target', () => {
  const linkLock = {
    '': { name: 'mixdog', version: '1.3.2' },
    'node_modules/linked': { resolved: 'packages/linked', link: true },
    'node_modules/dangling': { resolved: 'packages/gone', link: true },
    'packages/linked': { version: '1.0.0' },
  };
  const ship = (key, version) => [{ key, version, source: 'runtime.asar' }];
  assert.deepEqual(
    compareShippedVersions({ lockPackages: linkLock, shipped: ship('node_modules/linked', '1.0.0') }),
    []
  );
  const stale = compareShippedVersions({ lockPackages: linkLock, shipped: ship('node_modules/linked', '0.9.0') });
  assert.equal(stale.length, 1);
  assert.match(stale[0], /node_modules\/linked: shipped 0\.9\.0, lockfile 1\.0\.0/);
  const dangling = compareShippedVersions({ lockPackages: linkLock, shipped: ship('node_modules/dangling', '1.0.0') });
  assert.equal(dangling.length, 1);
  assert.match(dangling[0], /link target packages\/gone is missing/);
});

test('compareShippedVersions names a shipped manifest without a version', () => {
  assert.deepEqual(
    compareShippedVersions({ lockPackages, shipped: [{ key: 'node_modules/zod', version: undefined, source: 'sidecar' }] }),
    ['node_modules/zod: shipped manifest has no version, lockfile 3.25.76 (sidecar)']
  );
});
