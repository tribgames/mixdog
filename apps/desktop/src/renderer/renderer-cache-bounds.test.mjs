import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: [
    'navigator',
    'Element',
    'HTMLElement',
    'Node',
    'window',
    'sessionStorage',
    'MouseEvent',
    'Event',
    'CustomEvent',
  ],
});
window.mixdogDesktop = {};

const tweaks = await import('./visualize-tweaks-store.ts');
const pages = await import('./visualize-page-memory.ts');
const { runIdleReclaim } = await import('./idle-reclaim.ts');
await import('./visualize-store.ts');

test('visualize controls: bounded declarations and values; idle drops the declarations, never a value', () => {
  const block = JSON.stringify([{ id: 'size', type: 'range', var: '--size', min: 10, max: 20, step: 2, default: 14 }]);
  tweaks.setVisualizeTweakDefs('k', 't0', 0, block);
  const [size] = tweaks.visualizePaneTweaks('k', 't0', 0);
  for (let tab = 0; tab < 400; tab += 1) {
    tweaks.setVisualizeTweakDefs('k', `t${tab}`, 0, block);
    tweaks.setVisualizeTweakValue('k', `t${tab}`, 0, 0, size, '18');
  }
  assert.deepEqual(tweaks.visualizeTweakStats(), { defs: 64, values: 256 });
  runIdleReclaim();
  assert.deepEqual(tweaks.visualizeTweakStats(), { defs: 0, values: 256 });
  assert.deepEqual(tweaks.visualizeTweakValues('k', 't399', 0, 0), { size: '18' });
  tweaks.resetVisualizeTweakStore();
});

test('visualize pages: what the user left in them goes with their tab only, whatever their number and the idle reclaim', () => {
  pages.resetVisualizePageMemory();
  const key = (n) => pages.visualizePageKey('p', `t${n}`, 0, { target: 'a.html' });
  const fields = Array.from({ length: 64 }, (_, index) => ({ selector: `#f${index}`, value: 'x'.repeat(4_000) }));
  for (let n = 0; n < 200; n += 1) pages.rememberVisualizePage(key(n), { y: n, fields });
  runIdleReclaim();
  assert.equal(pages.visualizePageMemoryStats().pages, 200);
  assert.equal(pages.visualizePageRecord(key(0)).fields, fields);
  pages.pruneVisualizePages('p', [{ id: 't7', panes: [{}] }]);
  assert.equal(pages.visualizePageMemoryStats().pages, 1);
  assert.equal(pages.visualizePageRecord(key(7)).y, 7);
  pages.resetVisualizePageMemory();
});
