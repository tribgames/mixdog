import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['navigator', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement'],
});

const { useWorkspaceShortcuts } = await import(
  './app-workspace-shortcuts.ts'
);
const { setSessionTabMode } = await import('./session-tab-mode.ts');

function Harness({ actions }) {
  useWorkspaceShortcuts(actions);
  return null;
}

const idle = () => {};
const IDLE_ACTIONS = {
  tabs: [],
  activeTabKey: '',
  navigateTab: idle,
  startTask: idle,
  startProjectlessTask: idle,
  openSettings: idle,
  toggleSidebar: idle,
  toggleDock: idle,
  togglePanel: idle,
  openQuickAccess: idle,
  openCommandPalette: idle,
  openFindInFiles: idle,
  openTabSwitcher: idle,
  focusSiblingPane: idle,
  focusVerticalPane: idle,
  navigateBack: idle,
  navigateForward: idle,
};

async function mountKeymap(t, actions = {}, nodes = []) {
  const host = document.createElement('main');
  document.body.append(host, ...nodes);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    for (const node of nodes) node.remove();
  });
  await act(async () => {
    root.render(React.createElement(Harness, { actions: { ...IDLE_ACTIONS, ...actions } }));
  });
  return { host, root };
}

test('with a single tab Ctrl+W and Ctrl+Q close a view that is no conversation, and else nothing, the window included', async (t) => {
  const { root } = await mountKeymap(t);
  const show = (kind) =>
    act(async () => {
      const tabs = [{ key: 'shown', title: '', selection: { kind } }];
      root.render(React.createElement(Harness, { actions: { ...IDLE_ACTIONS, tabs, activeTabKey: 'shown' } }));
    });
  let closes = 0;
  const onClose = () => {
    closes += 1;
  };
  window.addEventListener('mixdog:close-active-tab', onClose);
  t.after(() => {
    window.removeEventListener('mixdog:close-active-tab', onClose);
    setSessionTabMode('multiple');
  });
  const press = (key) => {
    const event = new window.KeyboardEvent('keydown', { key, ctrlKey: true, bubbles: true, cancelable: true });
    window.dispatchEvent(event);
    return event.defaultPrevented;
  };
  const pressed = async (kind) => {
    await show(kind);
    closes = 0;
    return [press('w'), press('q'), closes];
  };
  setSessionTabMode('single');
  for (const kind of ['session', 'new', 'project', 'studio'])
    assert.deepEqual(await pressed(kind), [true, true, 0], kind);
  for (const kind of ['file', 'diff', 'pull-request', 'browser', 'terminal'])
    assert.deepEqual(await pressed(kind), [true, true, 2], kind);
  setSessionTabMode('multiple');
  assert.deepEqual(await pressed('session'), [true, true, 2]);
});
