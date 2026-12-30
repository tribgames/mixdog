import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';
import credits from './credits.json' with { type: 'json' };

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'navigator'],
});
const { CreditsPanel } = await import('./credits-panel.tsx');

const newer = { sponsors: ['newest-sponsor'], contributors: ['newest-contributor'] };
const answering = (value) => async () => [{ ok: true, value }];

async function open(readCapabilities, check) {
  window.mixdogDesktop = { readCapabilities };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(CreditsPanel)));
    check([...host.querySelectorAll('.credits-login')].map((node) => node.textContent));
    assert.equal(host.querySelector('[role="alert"]'), null);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
}

test('the built-in list stands after a bad answer or none', async () => {
  window.localStorage.clear();
  const builtIn = (shown) => assert.equal(shown[0], credits.sponsors[0]);
  await open(answering({}), builtIn);
  await open(answering({ people: { sponsors: 'x' } }), builtIn);
  await open(async () => [{ ok: false, error: 'unknown method' }], builtIn);
  await open(async () => {
    throw new Error('offline');
  }, builtIn);
});

test('a newer list is taken over, and shown at once from then on', async () => {
  window.localStorage.clear();
  const taken = (shown) => assert.deepEqual(shown, [...newer.sponsors, ...newer.contributors]);
  await open(answering({ people: newer }), taken);
  await open(() => new Promise(() => {}), taken);
  await open(answering({}), taken);
});
