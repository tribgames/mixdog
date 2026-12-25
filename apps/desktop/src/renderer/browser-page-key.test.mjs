import assert from 'node:assert/strict';
import test from 'node:test';

import { appMayTakeKey } from '../shared/browser-page-key.ts';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { jsdom: { url: 'https://mixdog.test/' } });
const { WORKSPACE_SHORTCUT_SPECS } = await import('./app-workspace-shortcuts.ts');

const NAMES = { '\u2191': 'ArrowUp', '\u2193': 'ArrowDown', '\u2190': 'ArrowLeft', '\u2192': 'ArrowRight' };
const CODES = { '[': 'BracketLeft', ']': 'BracketRight' };

test('every shortcut of the app is asked of it from a page that has the keyboard', () => {
  const asked = [];
  for (const { id, keys } of WORKSPACE_SHORTCUT_SPECS) {
    for (const chord of keys.flatMap((keys) => (keys === 'Ctrl+1\u20138' ? ['Ctrl+1', 'Ctrl+8'] : [keys]))) {
      const held = chord.split('+');
      const key = held.pop();
      const taken = appMayTakeKey({
        key: NAMES[key] ?? key,
        code: CODES[key] ?? '',
        ctrlKey: held.includes('Ctrl'),
        altKey: held.includes('Alt'),
        shiftKey: held.includes('Shift'),
        metaKey: false,
      });
      // Over a page the pane's own back and forward go first, and these two are the page's.
      if (chord !== 'Ctrl+[' && chord !== 'Ctrl+]') assert.equal(taken, true, `${id}: ${chord}`);
      asked.push(chord);
    }
  }
  assert.ok(asked.length > 25);
});
