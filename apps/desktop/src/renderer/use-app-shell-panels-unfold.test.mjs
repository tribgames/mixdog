// A foldable launched folded boots in the narrow shell; unfolding past it must
// bring the sidebar back per the saved preference, not the folded boot (#670).
import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'CustomEvent'],
  globals: {
    ResizeObserver: class {
      observe() {}
      disconnect() {}
    },
  },
});

let width = 344;
const queries = new Set();
window.matchMedia = (media) => {
  const max = Number(/max-width:\s*(\d+)px/u.exec(media)?.[1]);
  const query = {
    media,
    get matches() {
      return Number.isFinite(max) && width <= max;
    },
    listeners: new Set(),
    addEventListener(_type, listener) {
      this.listeners.add(listener);
    },
    removeEventListener(_type, listener) {
      this.listeners.delete(listener);
    },
  };
  queries.add(query);
  return query;
};
function resizeTo(next) {
  width = next;
  for (const query of queries) for (const listener of query.listeners) listener();
}

const { useAppShellPanels } = await import('./use-app-shell-panels.ts');
const { SIDEBAR_OPEN_KEY } = await import('./side-panel-preferences.ts');

test('unfolding a phone booted folded opens the sidebar per the saved preference', async () => {
  window.localStorage.setItem(SIDEBAR_OPEN_KEY, 'true');
  let panels;
  function Harness() {
    panels = useAppShellPanels('pane-1');
    return null;
  }
  const root = createRoot(document.getElementById('root'));
  await act(async () => root.render(React.createElement(Harness)));
  try {
    assert.equal(panels.sidebarOpen, false, 'folded: the drawer starts closed');
    await act(async () => resizeTo(1024));
    assert.equal(panels.sidebarOpen, true, 'unfolded: the saved open sidebar is back');
  } finally {
    await act(async () => root.unmount());
  }
});
