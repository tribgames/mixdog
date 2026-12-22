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
const setPhoneMark = (on) => act(async () => document.documentElement.toggleAttribute(PHONE_MARK, on));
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

// Galaxy Z Fold 5 in CSS px: cover 344 wide, inner 690 portrait / 829 landscape.
test('a window booted on the phone surface gets the saved sidebar once unfolded wide enough to dock it', async () => {
  window.localStorage.setItem(SIDEBAR_OPEN_KEY, 'true');
  const harness = await mountAt(344, { phoneSurface: true });
  try {
    assert.equal(harness.panels.sidebarOpen, false, 'folded: the drawer starts closed');
    await setPhoneMark(false);
    await act(async () => resizeTo(690));
    assert.equal(harness.panels.sidebarOpen, false, 'unfolded portrait is still the narrow band: drawer');
    await act(async () => resizeTo(829));
    assert.equal(harness.panels.sidebarOpen, true, 'unfolded landscape: the saved open sidebar is back');
  } finally {
    await harness.unmount();
  }
});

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

test('a foldable turned sideways while folded still gets the saved sidebar once unfolded', async () => {
  window.localStorage.setItem(SIDEBAR_OPEN_KEY, 'true');
  const harness = await mountAt(344, { phoneSurface: true });
  try {
    await act(async () => resizeTo(882));
    assert.equal(harness.panels.sidebarOpen, false, 'still a phone: the drawer stays closed');
    closePage();
    assert.equal(savedSidebar(), 'true');
    await setPhoneMark(false);
    assert.equal(harness.panels.sidebarOpen, true);
  } finally {
    await harness.unmount();
  }
});

test('a foldable launched unfolded in portrait gets the saved sidebar after folding and unfolding wide', async () => {
  for (const order of ['mark first', 'band first']) {
    window.localStorage.setItem(SIDEBAR_OPEN_KEY, 'true');
    const harness = await mountAt(690, { phoneSurface: false });
    try {
      await act(async () => resizeTo(344));
      await setPhoneMark(true);
      if (order === 'mark first') await setPhoneMark(false);
      await act(async () => resizeTo(829));
      if (order === 'band first') await setPhoneMark(false);
      assert.equal(harness.panels.sidebarOpen, true, order);
    } finally {
      await harness.unmount();
    }
  }
});

test('a sidebar closed by the user stays closed through folding and unfolding', async () => {
  window.localStorage.setItem(SIDEBAR_OPEN_KEY, 'true');
  const harness = await mountAt(829, { phoneSurface: false });
  try {
    await act(async () => harness.panels.toggleSidebar({ timeStamp: 1000 }));
    closePage();
    assert.equal(savedSidebar(), 'false');
    await act(async () => resizeTo(344));
    await setPhoneMark(true);
    await act(async () => resizeTo(829));
    await setPhoneMark(false);
    assert.equal(harness.panels.sidebarOpen, false);
    closePage();
    assert.equal(savedSidebar(), 'false');
  } finally {
    await harness.unmount();
  }
});

test('a sidebar the user toggles on a sideways phone is still saved', async () => {
  window.localStorage.setItem(SIDEBAR_OPEN_KEY, 'false');
  const harness = await mountAt(412, { phoneSurface: true });
  try {
    await act(async () => resizeTo(915));
    await act(async () => harness.panels.toggleSidebar({ timeStamp: 1000 }));
    closePage();
    assert.equal(savedSidebar(), 'true');
    await act(async () => harness.panels.toggleSidebar({ timeStamp: 2000 }));
    closePage();
    assert.equal(savedSidebar(), 'false');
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
