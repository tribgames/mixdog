import assert from 'node:assert/strict';
import test from 'node:test';

import { compareShippedVersions } from './verify-runtime-dependency-versions.mjs';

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
