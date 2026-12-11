import assert from 'node:assert/strict';
import test from 'node:test';

import { packageCacheKey } from './dependency-lock-cache-key.mjs';

const lock = ({ electron = '43.8.13', integrity = 'sha512-e', other = '1.0.0' } = {}) =>
  JSON.stringify({
    name: 'mixdog-desktop',
    version: '1.5.2',
    packages: {
      '': { name: 'mixdog-desktop', version: '1.5.2' },
      'node_modules/electron': { version: electron, integrity },
      'node_modules/other': { version: other, integrity: `sha512-${other}` },
    },
  });

test('a download cache follows its packages, not the rest of the lock', () => {
  const base = packageCacheKey(lock(), ['electron']);
  assert.equal(packageCacheKey(lock({ other: '2.0.0' }), ['electron']), base, 'another package moved');
  assert.notEqual(packageCacheKey(lock({ electron: '43.8.14' }), ['electron']), base);
  assert.notEqual(packageCacheKey(lock({ integrity: 'sha512-f' }), ['electron']), base);
  assert.throws(() => packageCacheKey(lock(), ['electron-builder']), /no electron-builder/);
});
