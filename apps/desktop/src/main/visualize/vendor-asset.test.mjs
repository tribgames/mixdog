import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { bundledMermaidSource } from './export-offscreen.ts';
import { bundledEchartsSource } from './inline-page.ts';
import { readVisualizeVendorAsset } from './vendor-asset.ts';

test('the bundled mermaid and echarts libraries load from disk', async () => {
  const [echarts, mermaid] = await Promise.all([bundledEchartsSource(), bundledMermaidSource()]);
  assert.ok(echarts.length > 100_000, 'echarts asset read from disk');
  assert.ok(mermaid.length > 100_000, 'mermaid asset read from disk');
});

test('readVisualizeVendorAsset reads from bundled assets directory without caching in V8', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-vendor-asset-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await mkdir(join(dir, 'assets'), { recursive: true });
  const assetFile = join(dir, 'assets', 'sample.min.js');

  await writeFile(assetFile, 'window.V = 1;', 'utf8');
  assert.equal(await readVisualizeVendorAsset('sample.min.js', 'nonexistent', dir), 'window.V = 1;');

  // Rewriting the file yields the new content, proving no V8 module/string cache holds it.
  await writeFile(assetFile, 'window.V = 2;', 'utf8');
  assert.equal(await readVisualizeVendorAsset('sample.min.js', 'nonexistent', dir), 'window.V = 2;');
});
