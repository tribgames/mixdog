// Per-row show/hide of the usage panel's limit rows (⋯ › Visible limits ›).
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const PREFS_KEY = 'mixdog.desktop.usage-rail-prefs.v2';

function installDom(t) {
  const dom = installTestDom(t, { expose: ['HTMLElement', 'Node', 'Element', 'localStorage'], rootId: 'root' });
  globalThis.ResizeObserver = class {
    observe() {}
    disconnect() {}
  };
  return dom;
}

test('stored hidden rows that are not strings are dropped on read', async (t) => {
  installDom(t);
  window.localStorage.setItem(PREFS_KEY, JSON.stringify({ hidden: ['codex:5H', 3, null, { a: 1 }] }));
  const { readRailPrefs } = await import('./use-usage-rail-pin.ts');
  assert.deepEqual(readRailPrefs().hidden, ['codex:5H']);
  window.localStorage.setItem(PREFS_KEY, JSON.stringify({ pinned: false }));
  assert.deepEqual(readRailPrefs().hidden, []);
});
