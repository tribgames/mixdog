// The rules of scripts/check-npm-packages.mjs: what the package must hold, with no tarball, and what the runtime archives
// beside it must be. (check-npm-packages.slow.test.mjs packs a real package.)
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { runtimeProblems } from './check-npm-packages.mjs';
import { runtimeManifest, writeRuntimeArchive } from './npm-runtime-assets.mjs';

const VERSION = '4.5.6';
const BUILD = 'c0ffee';

test('the runtime folder holds exactly the archives the manifest names, each of its bytes and its layout', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-runtime-check-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const built = join(dir, 'built');
  mkdirSync(built);
  for (const name of ['mixdog', 'mixdogd', 'mixdog-askpass']) writeFileSync(join(built, name), name);
  const assets = join(dir, 'assets');
  const archive = await writeRuntimeArchive({ key: 'linux-x64', from: [built], out: assets });
  const manifest = runtimeManifest({ archives: [archive], version: VERSION, buildId: BUILD, repository: 'o/r', tag: `v${VERSION}` });
  assert.deepEqual(await runtimeProblems({ manifest, dir: assets }), []);
  writeFileSync(join(assets, 'stray.txt'), 'x');
  const wrong = { ...manifest, targets: { 'linux-x64': { ...manifest.targets['linux-x64'], sha256: 'b'.repeat(64) }, 'win32-x64': { ...manifest.targets['linux-x64'], asset: 'mixdog-runtime-win32-x64.tar.gz' } } };
  const problems = (await runtimeProblems({ manifest: wrong, dir: assets })).join('\n');
  assert.match(problems, /holds stray\.txt, which is no asset of the runtime manifest/);
  assert.match(problems, /holds no mixdog-runtime-win32-x64\.tar\.gz/);
  assert.match(problems, /linux-x64: .* its SHA-256 is [0-9a-f]{64}, the release's is b{64}/);
});
