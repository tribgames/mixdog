import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';
import { waitFor } from '../test-support/wait-for.mjs';

const { window, root } = installTestDom(null, {
  rootId: 'root',
  expose: ['navigator', 'HTMLElement', 'Node'],
  jsdom: { pretendToBeVisual: true },
});
const { Stands } = await import('./content.tsx');
const { COVER_MAX_MS, useCoverHeld } = await import('./cover.ts');
const { PaneSurfaceCover, PaneSurfaceGate } = await import('../PaneSurfaceGate.tsx');

const h = React.createElement;
const covered = () => window.document.getElementById('separate-cover') !== null;
const after = (ms) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));
const self = { live() {} };
// The cover goes after COVER_MAX_MS whatever its part does. Kept here instead of run, so that on a busy machine too only
// the part itself lifts it.
const long = [];
const { setTimeout: later } = window;
window.setTimeout = (run, ms) => (ms === COVER_MAX_MS ? long.push(run) : later(run, ms));

function show(t, content) {
  const cover = window.document.createElement('div');
  cover.id = 'separate-cover';
  window.document.body.append(cover);
  t.after(async () => {
    await act(async () => root.render(null));
    cover.remove();
  });
  return act(async () => root.render(h(Stands, { self }, content)));
}
function Part({ loading, title = true }) {
  useCoverHeld(!title);
  return h('p', null, loading ? 'loading' : 'here');
}

test('a part that stands is shown in the next frame', async (t) => {
  await show(t, h(Part));
  assert.equal(covered(), true);
  await waitFor(() => !covered());
});

test('its picture stays until what the part shows is there', async (t) => {
  await show(t, h(Part, { title: false }));
  await after(80);
  assert.equal(covered(), true);
  await act(async () => root.render(h(Stands, { self }, h(Part))));
  await waitFor(() => !covered());
});

for (const [name, element] of [
  ['a surface behind its gate', (ready) => h(PaneSurfaceGate, { ready, label: 'Loading', children: null })],
  ['a conversation under its cover', (ready) => h(PaneSurfaceCover, { ready, label: 'Loading', revealOnReady: true })],
])
  test(`${name} is not shown as it loads`, async (t) => {
    await show(t, element(false));
    await after(80);
    assert.equal(covered(), true);
    await act(async () => root.render(h(Stands, { self }, element(true))));
    await waitFor(() => !covered());
  });

test('one that takes long shows that it loads', async (t) => {
  long.length = 0;
  await show(t, h(Part, { title: false }));
  await after(80);
  assert.equal(covered(), true);
  long[0]();
  assert.equal(covered(), false);
});
