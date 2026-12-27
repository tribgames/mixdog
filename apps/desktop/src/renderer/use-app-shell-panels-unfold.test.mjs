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
const { installMobileSurfaceMarker } = await import('./mobile-surface.ts');
const { SIDEBAR_OPEN_KEY } = await import('./side-panel-preferences.ts');
const PHONE_MARK = 'data-mixdog-mobile-tabs';
const savedSidebar = () => window.localStorage.getItem(SIDEBAR_OPEN_KEY);
const closePage = () => window.dispatchEvent(new window.Event('pagehide'));
async function mountAt(bootWidth, { phoneSurface }) {
  width = bootWidth;
  document.documentElement.toggleAttribute(PHONE_MARK, phoneSurface);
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

// Animation frames pause in the background, so the real marker clears after the band has already widened.
test('unfolding in the background brings the saved sidebar back and never saves the folded drawer over it', async (t) => {
  const define = (target, key, value) => {
    const before = Object.getOwnPropertyDescriptor(target, key);
    Object.defineProperty(target, key, { configurable: true, value });
    t.after(() => (before ? Object.defineProperty(target, key, before) : delete target[key]));
  };
  const showOn = (screenWidth, screenHeight) => {
    define(window, 'innerWidth', screenWidth);
    define(window.screen, 'width', screenWidth);
    define(window.screen, 'height', screenHeight);
  };
  const frames = [];
  define(window, 'requestAnimationFrame', (callback) => frames.push(callback));
  define(window, 'cancelAnimationFrame', () => {});
  define(
    window.navigator,
    'userAgent',
    'Mozilla/5.0 (Linux; Android 14; SM-F946B) AppleWebKit/537.36 Chrome/131 Mobile Safari/537.36'
  );
  showOn(344, 882);
  window.localStorage.setItem(SIDEBAR_OPEN_KEY, 'true');
  const harness = await mountAt(344, { phoneSurface: true });
  const removeMarker = installMobileSurfaceMarker();
  try {
    showOn(829, 690);
    await act(async () => {
      window.dispatchEvent(new window.Event('resize'));
      resizeTo(829);
    });
    assert.equal(document.documentElement.hasAttribute(PHONE_MARK), true, 'no frame has run yet');
    closePage();
    assert.equal(savedSidebar(), 'true', 'a page closed in the background keeps the saved choice');
    await act(async () => {
      for (const frame of frames.splice(0)) frame(0);
    });
    assert.equal(harness.panels.sidebarOpen, true, 'back in the foreground: the saved open sidebar is back');
    closePage();
    assert.equal(savedSidebar(), 'true');
  } finally {
    removeMarker();
    await harness.unmount();
  }
});
