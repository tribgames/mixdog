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
async function mountAt(bootWidth, { phoneSurface }) {
  width = bootWidth;
  if (phoneSurface) document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  else document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
  const harness = { panels: null };
  function Harness() {
    harness.panels = useAppShellPanels('pane-1');
    return null;
  }
  const root = createRoot(document.getElementById('root'));
  await act(async () => root.render(React.createElement(Harness)));
  harness.unmount = () => act(async () => root.unmount());
  return harness;
}

// Galaxy Z Fold 5 in CSS px: cover 344 wide, inner 690 portrait / 829 landscape.
test('a window booted on the phone surface gets the saved sidebar once unfolded wide enough to dock it', async () => {
  window.localStorage.setItem(SIDEBAR_OPEN_KEY, 'true');
  const harness = await mountAt(344, { phoneSurface: true });
  try {
    assert.equal(harness.panels.sidebarOpen, false, 'folded: the drawer starts closed');
    document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
    await act(async () => resizeTo(690));
    assert.equal(harness.panels.sidebarOpen, false, 'unfolded portrait is still the narrow band: drawer');
    await act(async () => resizeTo(829));
    assert.equal(harness.panels.sidebarOpen, true, 'unfolded landscape: the saved open sidebar is back');
  } finally {
    await harness.unmount();
  }
});

// An ordinary phone turned sideways (412x915 to 915x412) leaves the narrow band but stays a phone.
test('a phone turned sideways keeps its closed drawer', async () => {
  window.localStorage.setItem(SIDEBAR_OPEN_KEY, 'true');
  const harness = await mountAt(412, { phoneSurface: true });
  try {
    await act(async () => resizeTo(915));
    assert.equal(harness.panels.sidebarOpen, false);
  } finally {
    await harness.unmount();
  }
});

test('a narrow desktop or web boot keeps its folded sidebar when widened', async () => {
  window.localStorage.setItem(SIDEBAR_OPEN_KEY, 'true');
  const harness = await mountAt(600, { phoneSurface: false });
  try {
    await act(async () => resizeTo(1024));
    assert.equal(harness.panels.sidebarOpen, false);
  } finally {
    await harness.unmount();
  }
});
