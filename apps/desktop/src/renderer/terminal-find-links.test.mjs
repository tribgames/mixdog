import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Element', 'HTMLElement', 'KeyboardEvent', 'MouseEvent', 'Event', 'navigator'],
});

const { terminalLinksIn } = await import('./terminal-links.ts');

const linkTexts = (text) => terminalLinksIn(text).map((link) => [link.kind, link.text]);

test('a relative path is not linked: the shell reports no working folder, and the one the tab opened in may be stale', () => {
  // After `cd packages/a && npx tsc`, this names packages/a/src/index.ts, not <root>/src/index.ts.
  assert.deepEqual(linkTexts('src/index.ts:10:5 - error TS2322'), []);
  assert.deepEqual(linkTexts('./src/index.ts:10:5 ../lib/a.ts:3'), []);
  assert.deepEqual(linkTexts('vite.config.ts:7'), []);
});
