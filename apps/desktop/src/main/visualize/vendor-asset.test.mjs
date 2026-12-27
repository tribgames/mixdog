import assert from 'node:assert/strict';
import test from 'node:test';

import { bundledMermaidSource } from './export-offscreen.ts';
import { bundledEchartsSource } from './inline-page.ts';

test('the bundled mermaid and echarts libraries load from disk', async () => {
  const [echarts, mermaid] = await Promise.all([bundledEchartsSource(), bundledMermaidSource()]);
  assert.ok(echarts.length > 100_000, 'echarts asset read from disk');
  assert.ok(mermaid.length > 100_000, 'mermaid asset read from disk');
});
