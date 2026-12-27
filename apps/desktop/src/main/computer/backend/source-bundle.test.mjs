import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build as esbuild } from 'esbuild';
import { build as viteBuild } from 'vite';
import test from 'node:test';
import { overlayHtml } from '../overlay/content.ts';
import { computerSourceEsbuildPlugin, computerSourceVitePlugin } from '../../../../scripts/computer-source-assets.mjs';

test('desktop and harness bundles carry the overlay face without the font package beside them', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-overlay-font-bundle-'));
  const entry = fileURLToPath(new URL('../overlay/content.ts', import.meta.url));
  const expected = overlayHtml('ko');
  try {
    const esbuildOutput = join(directory, 'esbuild.mjs');
    await esbuild({
      entryPoints: [entry],
      outfile: esbuildOutput,
      bundle: true,
      platform: 'node',
      format: 'esm',
      plugins: [computerSourceEsbuildPlugin()],
      logLevel: 'silent',
    });
    const viteOutput = join(directory, 'vite.mjs');
    await viteBuild({
      configFile: false,
      plugins: [computerSourceVitePlugin()],
      logLevel: 'silent',
      build: {
        ssr: entry,
        outDir: dirname(viteOutput),
        emptyOutDir: false,
        minify: false,
        rollupOptions: { output: { format: 'es', entryFileNames: 'vite.mjs' } },
      },
    });
    // A bundle outside the repository cannot resolve the font package, so an
    // identical page proves the bytes were embedded rather than read at run time.
    for (const output of [esbuildOutput, viteOutput]) {
      const bundled = await import(pathToFileURL(output).href);
      assert.equal(bundled.overlayHtml('ko'), expected);
    }
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
