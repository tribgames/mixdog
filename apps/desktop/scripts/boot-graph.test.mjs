import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from '../src/renderer/test-support/cached-build.mjs';

const app = fileURLToPath(new URL('..', import.meta.url));
const source = (path) => resolve(app, path);
/** The module graph of `entries` as esbuild resolves it, the types stripped. */
const graphOf = (...entries) =>
  build({
    entryPoints: entries.map(source),
    absWorkingDir: app,
    outdir: 'graph',
    bundle: true,
    write: false,
    metafile: true,
    packages: 'external',
    format: 'esm',
    logLevel: 'silent',
  }).then(({ metafile }) => metafile.inputs);
const DESKTOP_ENTRIES = ['src/renderer/main.tsx', 'src/renderer/i18n.ts', 'src/renderer/bootstrap.tsx'];
const DIRECT_API = 'src/renderer/core-direct/install.ts';
let rendererGraph;
const renderer = () => (rendererGraph ??= graphOf(...DESKTOP_ENTRIES, DIRECT_API));

test('no part of the renderer reaches electron, what it loads on first use included', async () => {
  const modules = Object.entries(await renderer());
  assert.ok(modules.length >= 1000, 'graph resolved');
  assert.deepEqual(
    modules.filter(([, { imports }]) => imports.some(({ path }) => path === 'electron')).map(([path]) => path),
    []
  );
});
