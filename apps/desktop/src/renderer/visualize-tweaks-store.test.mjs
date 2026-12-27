import assert from 'node:assert/strict';
import test from 'node:test';

import { installTestDom } from './test-support/test-dom.mjs';
import {
  resetVisualizeTweakStore,
  resetVisualizeTweaks,
  setVisualizeTweakDefs,
  setVisualizeTweakValue,
  visualizePaneTweaks,
  visualizeTabHasTweaks,
  visualizeTweakValues,
  visualizeTweakVersion,
} from './visualize-tweaks-store.ts';

installTestDom(null, {
  html: '<html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['sessionStorage'],
});

const block = JSON.stringify([
  { id: 'accent', label: 'Accent', type: 'color', var: '--accent', default: '#3b82f6' },
  { id: 'size', type: 'range', var: '--size', min: 10, max: 20, step: 2, unit: 'px', default: 14 },
]);
const tab = {
  id: 'v1',
  label: 'Mockup',
  panes: [{ kind: 'html' }, { kind: 'html', version: 2 }],
  versions: [{ n: 1 }, { n: 3 }],
};

test('a page report sets or clears the pane controls; a malformed block yields its reason', () => {
  resetVisualizeTweakStore();
  assert.equal(visualizeTabHasTweaks('s1', tab), false);
  const ok = setVisualizeTweakDefs('s1', 'v1', 0, block);
  assert.equal(ok.tweaks.length, 2);
  assert.equal(visualizePaneTweaks('s1', 'v1', 0).length, 2);
  assert.equal(visualizeTabHasTweaks('s1', tab), true);
  assert.equal(visualizeTabHasTweaks('s2', tab), false, 'per session');
  assert.match(setVisualizeTweakDefs('s1', 'v1', 1, '{').error, /not valid JSON/);
  assert.deepEqual(visualizePaneTweaks('s1', 'v1', 1), [], 'a malformed block offers no controls');
  assert.equal(setVisualizeTweakDefs('s1', 'v1', 0, null), null);
  assert.equal(visualizeTabHasTweaks('s1', tab), false, 'a reloaded page without the block drops them');
});

test('values are kept per tab, pane and version, sanitized, and reset one or all', () => {
  resetVisualizeTweakStore();
  const [accent, size] = setVisualizeTweakDefs('s1', 'v1', 0, block).tweaks;
  assert.equal(visualizeTweakVersion(tab, tab.panes[0]), 3, 'live = the newest version');
  assert.equal(visualizeTweakVersion(tab, tab.panes[1]), 2, 'a kept version is its own');
  assert.equal(setVisualizeTweakValue('s1', 'v1', 0, 3, accent, '#FF0000'), true);
  assert.equal(setVisualizeTweakValue('s1', 'v1', 0, 3, accent, 'url(x)'), false);
  assert.equal(setVisualizeTweakValue('s1', 'v1', 0, 3, size, 99), true);
  assert.deepEqual(visualizeTweakValues('s1', 'v1', 0, 3), { accent: '#ff0000', size: '20' });
  assert.deepEqual(visualizeTweakValues('s1', 'v1', 0, 4), {}, 'a new version starts from the defaults');
  assert.deepEqual(visualizeTweakValues('s2', 'v1', 0, 3), {}, 'per session');
  // Setting a control back to its default stores no override.
  setVisualizeTweakValue('s1', 'v1', 0, 3, size, 14);
  assert.deepEqual(visualizeTweakValues('s1', 'v1', 0, 3), { accent: '#ff0000' });
  setVisualizeTweakValue('s1', 'v1', 0, 3, size, 18);
  resetVisualizeTweaks('s1', 'v1', 0, 3, 'accent');
  assert.deepEqual(visualizeTweakValues('s1', 'v1', 0, 3), { size: '18' });
  resetVisualizeTweaks('s1', 'v1', 0, 3);
  assert.deepEqual(visualizeTweakValues('s1', 'v1', 0, 3), {});
});
