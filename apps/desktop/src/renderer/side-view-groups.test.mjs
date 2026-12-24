import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  attachSideView,
  DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT,
  detachSideView,
  isSideViewAttached,
  railSideViews,
  sideViewHost,
} from './side-view-groups.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { normalizeWorkbenchSideViewLayout, useWorkbenchSideViewLayout } from './workbench-side-view-model.ts';

const LAYOUT_KEY = 'mixdog.desktop.workbench-side-view-layout.v1';
const MIGRATED_KEY = 'mixdog.desktop.workbench-side-view-layout.pane-bound-right.v1';
const FIRST = DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT;
const VIEWS = [...FIRST.left.flat(), ...FIRST.right.flat(), 'usage', 'files'];

const under = (layout, id, target) => attachSideView(layout, id, 'left', target, 'after');
const toPanel = (layout, id) => attachSideView(layout, id, 'panel', null, 'after');

test('a view stands in one place: attaching moves it, and taking it out returns it to its own', () => {
  const grouped = under(FIRST, 'search', 'sessions');
  assert.deepEqual(grouped.left[0], ['sessions', 'search']);
  const moved = toPanel(grouped, 'search');
  assert.deepEqual(moved.left[0], ['sessions']);
  assert.deepEqual(moved.panel, ['search']);
  assert.equal(sideViewHost(moved, 'search'), 'panel');
  assert.ok(isSideViewAttached(moved, 'search'));
  assert.deepEqual(detachSideView(moved, 'search'), FIRST);
});

test('the rail keeps the place of a view attached in the side panel, and has no entry for usage', () => {
  const layout = toPanel(under(FIRST, 'usage', 'sessions'), 'agents');
  assert.deepEqual(railSideViews(layout), FIRST.left.flat());
});

test('usage goes back to the rail foot and the terminal to the dock when taken out', () => {
  const usage = under(FIRST, 'usage', 'sessions');
  assert.deepEqual(usage.left[0], ['sessions', 'usage']);
  assert.equal(sideViewHost(detachSideView(usage, 'usage'), 'usage'), null);
  const terminal = toPanel(FIRST, 'terminal');
  assert.deepEqual(terminal.right, FIRST.right, 'the dock keeps its terminal for a pane whose panel cannot show');
  assert.deepEqual(detachSideView(terminal, 'terminal'), FIRST);
});

test('what may not attach changes nothing: the dock views anywhere, a conversation view on the left', () => {
  for (const id of ['browser', 'visualize', 'session-diff', 'routines', 'room']) {
    assert.equal(toPanel(FIRST, id), FIRST, id);
    assert.equal(under(FIRST, id, 'sessions'), FIRST, id);
  }
  for (const id of ['terminal', 'files']) assert.equal(under(FIRST, id, 'sessions'), FIRST, id);
});

test('a side holds three parts, the session sections counting as one of the panel', () => {
  const three = under(under(FIRST, 'search', 'sessions'), 'usage', 'search');
  assert.deepEqual(three.left[0], ['sessions', 'search', 'usage']);
  assert.equal(under(three, 'agents', 'sessions'), three);
  const reordered = attachSideView(three, 'usage', 'left', 'sessions', 'before');
  assert.deepEqual(reordered.left[0], ['usage', 'sessions', 'search'], 'a full group still changes its order');
  const panel = toPanel(toPanel(FIRST, 'terminal'), 'files');
  assert.equal(toPanel(panel, 'search'), panel);
  assert.deepEqual(attachSideView(panel, 'files', 'panel', 'terminal', 'before').panel, ['files', 'terminal']);
});

test('the left never becomes empty, not even down to usage', () => {
  const layout = normalizeWorkbenchSideViewLayout({ left: [['sessions', 'usage']], right: [] }, ['sessions', 'usage']);
  assert.deepEqual(layout.left, [['sessions', 'usage']]);
  assert.equal(toPanel(layout, 'sessions'), layout);
});

test('a layout stored by 1.5.9 loads as it was, and a broken one keeps every view once', () => {
  const stored = { left: [['agents'], ['sessions', 'projects']], right: [['terminal'], ['browser']] };
  const loaded = normalizeWorkbenchSideViewLayout(stored);
  const named = loaded.left.filter((group) => stored.left.flat().includes(group[0]));
  assert.deepEqual(named, stored.left);
  assert.equal('panel' in loaded, false);
  assert.deepEqual([...loaded.left.flat()].sort(), [...FIRST.left.flat()].sort());

  const broken = normalizeWorkbenchSideViewLayout({
    left: [['usage'], ['sessions', 'terminal', 'usage', 'agents', 'skills']],
    panel: ['browser', 'agents', 'terminal', 'search', 'files', 'terminal'],
  });
  assert.deepEqual(broken.left[0], ['sessions', 'usage', 'agents']);
  assert.deepEqual(broken.panel, ['terminal', 'search']);
  const everywhere = [...broken.left.flat(), ...broken.panel];
  assert.equal(new Set(everywhere).size, everywhere.length);
});

function mountHook(t, { available = VIEWS, single = false } = {}) {
  const { root } = installTestDom(t, { rootId: 'root', jsdom: { url: 'https://mixdog.test/' } });
  window.localStorage.setItem(MIGRATED_KEY, '1');
  const hook = { current: null };
  function Harness(props) {
    hook.current = useWorkbenchSideViewLayout(props.available, props.single);
    return null;
  }
  const render = (props = {}) =>
    act(async () => root.render(React.createElement(Harness, { available, single, ...props })));
  return { hook, render, unmount: () => act(async () => root.unmount()) };
}

test('the arrangement is stored, follows another window, and resets to the first one', async (t) => {
  const { hook, render, unmount } = mountHook(t);
  await render();
  await act(async () => {
    assert.equal(hook.current.attach('terminal', 'panel', null, 'after'), true);
  });
  assert.equal(hook.current.sideOf('terminal'), 'panel');
  assert.deepEqual(JSON.parse(window.localStorage.getItem(LAYOUT_KEY)).panel, ['terminal']);

  const other = under(FIRST, 'usage', 'sessions');
  window.localStorage.setItem(LAYOUT_KEY, JSON.stringify(other));
  await act(async () => window.dispatchEvent(new window.StorageEvent('storage', { key: LAYOUT_KEY })));
  assert.deepEqual(hook.current.layout.left[0], ['sessions', 'usage']);
  assert.equal(hook.current.layout.panel, undefined);

  await act(async () => void hook.current.reset());
  assert.deepEqual(hook.current.layout, FIRST);
  await unmount();
});

test('a window without a view keeps where it stands for the windows that have it', async (t) => {
  const { hook, render, unmount } = mountHook(t, { available: VIEWS.filter((id) => id !== 'ports') });
  window.localStorage.setItem(LAYOUT_KEY, JSON.stringify(under(FIRST, 'ports', 'sessions')));
  await render();
  assert.deepEqual(hook.current.layout.left[0], ['sessions']);
  await act(async () => void hook.current.attach('search', 'panel', null, 'after'));
  assert.deepEqual(JSON.parse(window.localStorage.getItem(LAYOUT_KEY)).left[0], ['sessions', 'ports']);
  await unmount();
});

test('the phone shows every view in its own place and changes nothing that is stored', async (t) => {
  const { hook, render, unmount } = mountHook(t, { single: true });
  const stored = JSON.stringify(toPanel(under(FIRST, 'usage', 'sessions'), 'search'));
  window.localStorage.setItem(LAYOUT_KEY, stored);
  await render();
  assert.deepEqual(hook.current.layout, FIRST);
  assert.equal(hook.current.attach('agents', 'panel', null, 'after'), false);
  assert.equal(window.localStorage.getItem(LAYOUT_KEY), stored);
  await unmount();
});

test('a view the side panel has no room for shows in its own place without moving', async (t) => {
  const { hook, render, unmount } = mountHook(t);
  window.localStorage.setItem(LAYOUT_KEY, JSON.stringify(toPanel(FIRST, 'search')));
  await render();
  await act(async () => hook.current.showAtHome('search'));
  assert.deepEqual(hook.current.layout, FIRST);
  assert.equal(hook.current.sideOf('search'), 'panel');
  await act(async () => hook.current.showAtHome(null));
  assert.deepEqual(hook.current.layout.panel, ['search']);
  await unmount();
});
