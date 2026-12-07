import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import {
  builtMainOutputDir,
  resolveBuiltMainAssetPath,
  resolveBuiltPreloadPath,
  setMainOutputDir,
} from './built-paths.ts';

test('built-paths resolves preload and main assets from the main output root regardless of chunk placement', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-built-paths-'));
  t.after(async () => {
    setMainOutputDir('');
    await rm(root, { recursive: true, force: true });
  });

  const mainDir = join(root, 'out', 'main');
  const preloadDir = join(root, 'out', 'preload');
  const assetsDir = join(mainDir, 'assets');
  await mkdir(assetsDir, { recursive: true });
  await mkdir(preloadDir, { recursive: true });
  await writeFile(join(mainDir, 'index.js'), '// entry\n');
  await writeFile(join(preloadDir, 'browser-page.js'), '// preload\n');
  await writeFile(join(assetsDir, 'mermaid.min.js'), '// mermaid\n');

  // Non-built directory (no index.js) is ignored so source/test runs keep using fallbacks.
  setMainOutputDir(root);
  assert.equal(builtMainOutputDir(), null);

  // Built main directory anchors preload and asset resolution for every chunk.
  setMainOutputDir(mainDir);
  assert.equal(builtMainOutputDir(), mainDir);
  assert.equal(resolveBuiltPreloadPath('browser-page.js'), join(preloadDir, 'browser-page.js'));
  assert.equal(resolveBuiltMainAssetPath('mermaid.min.js'), join(assetsDir, 'mermaid.min.js'));
  assert.equal(resolveBuiltMainAssetPath('missing.min.js'), null);
});
