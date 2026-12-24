import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';

import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Element', 'HTMLElement', 'Event'],
});

const { useSessionRailFolds } = await import('./session-rail-folds.ts');
const KEY = 'mixdog.desktop.session-rail-folds.v2';

async function mount(sessionId) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const latest = {};
  function Probe() {
    Object.assign(latest, useSessionRailFolds(sessionId));
    return null;
  }
  await act(async () => root.render(React.createElement(Probe)));
  return { latest, unmount: () => act(async () => root.unmount()) };
}

test('a viewed session with no folds stores nothing; a written fold stays as set', async () => {
  window.localStorage.removeItem(KEY);
  const view = await mount('viewed');
  assert.equal(view.latest.groupOpen('agents:x', true), true);
  assert.equal(window.localStorage.getItem(KEY), null, 'viewing writes nothing');
  await act(async () => view.latest.setGroups({ 'agents:a': false, 'agents:gone': true }));
  await act(async () => view.latest.setGroups({ 'agents:b': false }));
  const stored = JSON.parse(window.localStorage.getItem(KEY)).viewed.groups;
  assert.deepEqual(stored, { 'agents:a': false, 'agents:gone': true, 'agents:b': false });
  await view.unmount();
});

test('folds that could not be stored are read back from memory', async () => {
  const original = window.localStorage.setItem.bind(window.localStorage);
  Object.defineProperty(window.localStorage, 'setItem', {
    configurable: true,
    value: () => {
      throw new Error('quota');
    },
  });
  try {
    const view = await mount('unwritable');
    await act(async () => view.latest.setGroups({ done: true }));
    assert.equal(view.latest.groupOpen('done', false), true);
    await view.unmount();
  } finally {
    Object.defineProperty(window.localStorage, 'setItem', { configurable: true, value: original });
  }
});

test('another window’s choice of sections, their order and their folds show at once, and a change here keeps it', async (t) => {
  const HIDDEN = 'mixdog.desktop.session-rail-hidden.v1';
  const ORDER = 'mixdog.desktop.session-rail-order.v1';
  t.after(() => window.localStorage.clear());
  // Two windows of the app: a store each over the one storage, which tells the other window of a write.
  const here = await import('./session-rail-folds.ts?window=here');
  const there = await import('./session-rail-folds.ts?window=there');
  const heard = (key) =>
    act(async () =>
      window.dispatchEvent(new window.StorageEvent('storage', { key, storageArea: window.localStorage }))
    );
  const shown = {};
  function Panel() {
    shown.hidden = here.useHiddenSessionRailSections();
    shown.order = here.useSessionRailOrder();
    shown.goalOpen = here.useSessionRailFolds('shared').isOpen('goal');
    return null;
  }
  let folds;
  function OtherPanel() {
    folds = there.useSessionRailFolds('shared');
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render([Panel, OtherPanel].map((view, key) => React.createElement(view, { key }))));
  assert.deepEqual([shown.hidden, shown.order[0], shown.goalOpen], [[], 'info', true]);

  there.toggleSessionRailSection('git');
  await heard(HIDDEN);
  assert.deepEqual(shown.hidden, ['git']);
  await act(async () => here.toggleSessionRailSection('context'));
  assert.deepEqual(JSON.parse(window.localStorage.getItem(HIDDEN)), ['context', 'git'], 'both windows’ choices');

  there.moveSessionRailCategory('git', 'info', false);
  await heard(ORDER);
  assert.equal(shown.order[0], 'git');
  await act(async () => here.moveSessionRailCategory('todo', 'git', false));
  assert.deepEqual(JSON.parse(window.localStorage.getItem(ORDER)).slice(0, 3), ['todo', 'git', 'info']);

  await act(async () => folds.toggle('goal'));
  await heard(KEY);
  assert.equal(shown.goalOpen, false);

  window.localStorage.clear();
  await heard(null);
  assert.deepEqual([shown.hidden, shown.order[0], shown.goalOpen], [[], 'info', true], 'a cleared storage');
  await act(async () => root.unmount());
});

test('hidden sections are this device’s: read back on the next start, an unknown one dropped, any other shown', async () => {
  const HIDDEN = 'mixdog.desktop.session-rail-hidden.v1';
  const stored = () => JSON.parse(window.localStorage.getItem(HIDDEN));
  try {
    window.localStorage.setItem(HIDDEN, JSON.stringify(['git', 'worktrees', 'goal']));
    const first = await import('./session-rail-folds.ts?hidden=first');
    const hidden = (store) => store.SESSION_RAIL_CATEGORIES.filter((id) => !store.isSessionRailSectionShown(id));
    assert.deepEqual(hidden(first), ['goal', 'git']);
    first.toggleSessionRailSection('git');
    first.toggleSessionRailSection('info');
    assert.deepEqual(hidden(first), ['info', 'goal']);
    assert.deepEqual(stored().sort(), ['goal', 'info']);
    assert.deepEqual(hidden(await import('./session-rail-folds.ts?hidden=second')), ['info', 'goal']);
    window.localStorage.setItem(HIDDEN, '{broken');
    assert.deepEqual(hidden(await import('./session-rail-folds.ts?hidden=broken')), []);
  } finally {
    window.localStorage.removeItem(HIDDEN);
  }
});
