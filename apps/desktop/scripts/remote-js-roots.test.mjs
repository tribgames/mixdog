import assert from 'node:assert/strict';
import { mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { makeTempDirSync } from '../../../scripts/lib/scoped-temp.mjs';
import { deriveRemoteRoots, trimManifest, verifyInstalledTree } from './remote-js-roots.mjs';

const write = (root, file, text) => {
  mkdirSync(dirname(join(root, file)), { recursive: true });
  writeFileSync(join(root, file), text);
};

test('the real package: the 5 roots, nothing that only the agent runtime or the desktop loads', () => {
  const repo = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
  const names = [...deriveRemoteRoots({ packageRootDir: repo }).roots.keys()].sort();
  for (const needed of ['sharp', 'pptxgenjs', '@napi-rs/canvas', 'jszip', 'yaml']) {
    assert.ok(names.includes(needed), needed);
  }
  for (const absent of [
    'openai',
    'electron',
    'pdfjs-dist',
    'pdf-lib',
    'tesseract.js',
    'puppeteer-core',
    'jsdom',
    '@formulajs/formulajs',
  ]) {
    assert.equal(names.includes(absent), false, absent);
  }
});

test('an installed tree missing a reached dependency fails; only inapplicable optional ones may be absent', () => {
  const pkg = makeTempDirSync('installed-tree');
  write(pkg, 'package.json', JSON.stringify({ dependencies: { a: '1' } }));
  write(
    pkg,
    'node_modules/a/package.json',
    JSON.stringify({ name: 'a', dependencies: { b: '1' }, optionalDependencies: { 'a-native': '1' } })
  );
  write(pkg, 'node_modules/b/package.json', JSON.stringify({ name: 'b' }));
  assert.throws(
    () => verifyInstalledTree(pkg, new Set()),
    /a-native \(optional dependency of a\) is reached but not installed/
  );
  assert.doesNotThrow(() => verifyInstalledTree(pkg, new Set(['a-native'])));
  rmSync(join(pkg, 'node_modules/b'), { recursive: true });
  assert.throws(
    () => verifyInstalledTree(pkg, new Set(['a-native'])),
    /b \(dependency of a\) is reached but not installed/
  );
});

const lock = {
  lockfileVersion: 3,
  packages: {
    '': { name: 'x', dependencies: { a: '^1', unused: '^1' }, devDependencies: { dev: '1' } },
    'node_modules/a': {
      version: '1.0.0',
      dependencies: { b: '^1' },
      optionalDependencies: {
        'a-linux-x64': '1',
        'a-linuxmusl-x64': '1',
        'a-darwin-arm64': '1',
        '@img/sharp-wasm32': '1',
      },
    },
    'node_modules/b': { version: '1.0.0', dependencies: { c: '^2' } },
    'node_modules/b/node_modules/c': { version: '2.0.0' },
    'node_modules/c': { version: '1.0.0' },
    'node_modules/a-linux-x64': { os: ['linux'], cpu: ['x64'] },
    'node_modules/a-linuxmusl-x64': { os: ['linux'], cpu: ['x64'], libc: ['musl'] },
    'node_modules/a-darwin-arm64': { os: ['darwin'], cpu: ['arm64'] },
    'node_modules/@img/sharp-wasm32': {},
    'node_modules/unused': { version: '1.0.0' },
  },
};
const manifest = { dependencies: { a: '^1', unused: '^1' }, overrides: { a: '^1', unused: '^1' }, scripts: { x: 'y' } };

test('the trim keeps the roots and what they reach, resolving nested copies, for one platform', () => {
  const linux = trimManifest({ manifest, lock, roots: ['a'], target: { os: 'linux', cpu: 'x64', libc: 'glibc' } });
  assert.deepEqual(Object.keys(linux.lock.packages).sort(), [
    '',
    'node_modules/a',
    'node_modules/a-linux-x64',
    'node_modules/b',
    'node_modules/b/node_modules/c',
  ]);
  assert.deepEqual(linux.manifest.dependencies, { a: '^1' });
  assert.deepEqual(linux.lock.packages[''].dependencies, { a: '^1' });
  assert.deepEqual(linux.manifest.overrides, { a: '^1' });
  assert.equal(linux.manifest.scripts, undefined);
  const mac = trimManifest({ manifest, lock, roots: ['a'], target: { os: 'darwin', cpu: 'arm64' } });
  assert.ok(mac.lock.packages['node_modules/a-darwin-arm64']);
  assert.equal(mac.lock.packages['node_modules/a-linux-x64'], undefined);
});
