import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { openTabMenu, pickTabMenu, pressTabMenuKey, tabMenuItems } from './test-support/tab-menu.mjs';
import { waitFor } from './test-support/wait-for.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'KeyboardEvent', 'Event', 'CustomEvent', 'navigator'],
});
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
globalThis.ResizeObserver = window.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
globalThis.MutationObserver ??= window.MutationObserver;
Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' });
const setUserAgent = (value) =>
  Object.defineProperty(window.navigator, 'userAgent', { configurable: true, get: () => value });

const { navigationKey, newBrowserSelection, browserTabTitle } = await import('./text-format.ts');
const { parsePaneLayout } = await import('./pane-layout-parse.ts');
const { openTabInPaneLeaf, updateTabSelectionInPaneLeaf } = await import('./pane-layout.ts');
const { browserHeaderActions } = await import('./BrowserPane.lazy.tsx');
const { default: BrowserPane } = await import('./BrowserPane.lazy.tsx');
const { WorkspaceTabStrip } = await import('./WorkspaceTabStrip.tsx');
const { useAppTabActions } = await import('./app-root/use-app-tab-actions.ts');
const { requestBrowserInMain } = await import('./browser-main-request.ts');
const { setSessionTabMode } = await import('./session-tab-mode.ts');
setSessionTabMode('multiple');

/** The host has handed the pane a page frame. Not the cover giving way: its 1 s fallback (useGuestPainted) would hide
 *  a frame that never painted. */
const painted = (view) => waitFor(() => view.delivered() > 0);

test('popup tabs are selectable and closable from the strip without a new-tab button', async () => {
  const { BrowserTabStrip } = await import('./BrowserTabStrip.tsx');
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const selected = [];
  const closed = [];
  const tabs = [
    { id: 'page', url: 'https://a.test/', title: 'Page', active: true, loading: false, kind: 'page' },
    { id: 'pop', url: 'https://b.test/', title: 'Login', active: false, loading: false, kind: 'popup' },
  ];
  await act(async () =>
    root.render(
      React.createElement(BrowserTabStrip, {
        tabs,
        onSelect: async (id) => void selected.push(id),
        onClose: async (id) => void closed.push(id),
      })
    )
  );
  assert.equal(host.querySelector('.browser-tab-new'), null);
  await act(async () => host.querySelector('[data-page-id="pop"]').click());
  await act(async () => host.querySelectorAll('.browser-tab-close')[1].click());
  assert.deepEqual(selected, ['pop']);
  assert.deepEqual(closed, ['pop']);
  await act(async () => root.unmount());
  host.remove();
});

test('the tab menu closes the others or those to the right, on the right-clicked tab once the selected one goes', async () => {
  const { BrowserTabStrip } = await import('./BrowserTabStrip.tsx');
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const calls = [];
  let tabs = ['p1', 'p2', 'p3', 'p4'].map((id) => ({
    id,
    url: `https://${id}.test/`,
    title: id,
    active: id === 'p4',
    loading: false,
    kind: 'page',
  }));
  const render = () =>
    root.render(
      React.createElement(BrowserTabStrip, {
        tabs,
        onSelect: async (id) => {
          calls.push(['select', id]);
          tabs = tabs.map((tab) => ({ ...tab, active: tab.id === id }));
          render();
        },
        onClose: async (id) => {
          calls.push(['close', id]);
          tabs = tabs.filter((tab) => tab.id !== id);
          render();
        },
      })
    );
  const tab = (id) => host.querySelector(`[data-page-id="${id}"]`);
  try {
    await act(async () => render());
    await openTabMenu(tab('p2'));
    assert.deepEqual(tabMenuItems(), [
      ['Close tab', true],
      ['Close Others', true],
      ['Close to the Right', true],
    ]);
    assert.deepEqual(calls, [], 'opening the menu selects nothing');
    await pickTabMenu('Close to the Right');
    assert.deepEqual(calls.splice(0), [
      ['select', 'p2'],
      ['close', 'p3'],
      ['close', 'p4'],
    ]);

    await pressTabMenuKey(tab('p2'));
    assert.deepEqual(tabMenuItems().at(-1), ['Close to the Right', false], 'the last tab has none to its right');
    await pickTabMenu('Close Others');
    assert.deepEqual(calls, [['close', 'p1']], 'the selected tab stays selected');
    await pressTabMenuKey(tab('p2'), { key: 'ContextMenu' });
    assert.deepEqual(tabMenuItems(), [
      ['Close tab', true],
      ['Close Others', false],
      ['Close to the Right', false],
    ]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('browser selection has a stable key, persists and restores with the layout', () => {
  const selection = newBrowserSelection('https://example.test/a', 'Example');
  assert.match(selection.id, /^main-browser-[A-Za-z0-9_-]+$/);
  assert.equal(navigationKey(selection), `browser:${selection.id}`);
  assert.notEqual(newBrowserSelection('https://example.test/a').id, selection.id);

  const layout = {
    type: 'leaf',
    id: 'main',
    tabs: [{ kind: 'session', id: 's1' }, selection],
    activeKey: navigationKey(selection),
  };
  assert.deepEqual(parsePaneLayout(JSON.parse(JSON.stringify(layout))), layout);
  // Title is optional; the last URL is what makes the page restorable.
  const bare = { kind: 'browser', id: 'main-browser-x', url: 'https://example.test/' };
  assert.deepEqual(parsePaneLayout({ type: 'leaf', id: 'a', tabs: [bare], activeKey: 'browser:main-browser-x' }).tabs, [
    bare,
  ]);
});

test('a retired id-less browser tab is dropped while a url-less new one is not accepted', () => {
  const parsed = parsePaneLayout({
    type: 'leaf',
    id: 'a',
    tabs: [
      { kind: 'browser', id: 'old' },
      { kind: 'session', id: 's1' },
    ],
    activeKey: 'session:s1',
  });
  assert.deepEqual(parsed.tabs, [{ kind: 'session', id: 's1' }]);
});

test('browser tab title is the page title, falling back to the host', () => {
  assert.equal(
    browserTabTitle({ kind: 'browser', id: 'b', url: 'https://example.test:8080/x', title: 'Docs' }),
    'Docs'
  );
  assert.equal(browserTabTitle({ kind: 'browser', id: 'b', url: 'https://example.test:8080/x' }), 'example.test:8080');
});

test('updating a browser tab keeps its position and the active tab', () => {
  const selection = newBrowserSelection('https://example.test/');
  let root = { type: 'leaf', id: 'a', tabs: [{ kind: 'session', id: 's1' }], activeKey: 'session:s1' };
  root = openTabInPaneLeaf(root, 'a', selection);
  root = openTabInPaneLeaf(root, 'a', { kind: 'session', id: 's1' });
  const next = updateTabSelectionInPaneLeaf(root, 'a', { ...selection, url: 'https://example.test/b', title: 'B' });
  assert.equal(next.activeKey, 'session:s1');
  assert.deepEqual(next.tabs[1], { ...selection, url: 'https://example.test/b', title: 'B' });
});

test('side browser menu offers Open in main tab after Device view; the system browser is the header’s own button', () => {
  const base = {
    viewportPresetId: 'responsive',
    selectViewportPreset() {},
    credentialSuggestions: [],
    credentialBusy: false,
    credentialStatus: 'idle',
    fillStoredCredential() {},
  };
  let opened = 0;
  const withUrl = browserHeaderActions({ ...base, currentUrl: 'https://example.test/', onOpenInMain: () => opened++ });
  const ids = withUrl.map((action) => action.id);
  assert.deepEqual(ids.slice(0, 2), ['device', 'open-main']);
  assert.equal(ids.includes('open-external'), false);
  // The main tab has no dock header: there it stays in ⋯.
  const main = browserHeaderActions({ ...base, currentUrl: 'https://example.test/', externalInMenu: true });
  assert.ok(main.some((action) => action.id === 'open-external'));
  const action = withUrl.find((entry) => entry.id === 'open-main');
  assert.equal(action.label, 'Open in main tab');
  assert.equal(action.disabled, false);
  assert.ok(action.icon);
  action.onSelect();
  assert.equal(opened, 1);
  const blank = browserHeaderActions({ ...base, currentUrl: '', onOpenInMain() {} });
  assert.equal(blank.find((entry) => entry.id === 'open-main').disabled, true);
  const hidden = browserHeaderActions({ ...base, currentUrl: 'https://example.test/' });
  assert.equal(
    hidden.some((entry) => entry.id === 'open-main'),
    false
  );
});

test('tab strip shows a globe icon, the page title and a close control for a browser tab', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const selection = newBrowserSelection('https://example.test/', 'Example page');
  const tab = { key: navigationKey(selection), title: browserTabTitle(selection), selection };
  try {
    await act(async () =>
      root.render(
        React.createElement(WorkspaceTabStrip, {
          tabs: [tab],
          activeKey: tab.key,
          onSelectTab() {},
          onCloseTab() {},
          onReorderTab() {},
          onNewTask() {},
        })
      )
    );
    const node = host.querySelector(`[data-tab-key="${tab.key}"]`);
    assert.ok(node);
    assert.equal(node.querySelector('svg.lucide-globe')?.getAttribute('width'), '16');
    assert.equal(node.querySelector('.workspace-tab-main span').textContent, 'Example page');
    assert.ok(node.querySelector('.workspace-tab-close'));
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('Open in main tab request opens a browser tab in the owning pane and folds the side panel', async () => {
  const opened = [];
  const folded = [];
  const focused = [];
  const leaf = { id: 'leaf-1', tabs: [{ kind: 'session', id: 's1' }], activeKey: 'session:s1' };
  const paneWorkspace = {
    leaves: [leaf],
    focusedLeafId: 'leaf-1',
    focusedLeaf: leaf,
    focusLeaf: (id) => focused.push(id),
    openInFocused: (selection) => opened.push(selection),
    splitFocused() {},
  };
  function Harness() {
    useAppTabActions({
      paneWorkspace,
      setTabs() {},
      closeSidebarPanels() {},
      setSessionSideSurface() {},
      paneSideDocks: { select() {}, temporarySelect() {} },
      closePaneRightRegion: (id) => folded.push(id),
      sessionPaneSurfaces: {
        agentSessionPanels: new Map(),
        browserSurfaces: new Map(),
        pendingBrowserAutoReveal: { current: new Set() },
        browserAutoRevealSuppressed: { current: new Set() },
        pendingDockReveals: { current: new Map() },
        dockRevealTick: 0,
      },
      openFileTab() {},
      openSession: async () => {},
      activeProjectPath: '/p',
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Harness)));
    requestBrowserInMain({ sessionId: 's1', url: 'https://example.test/a', title: 'A' });
    assert.deepEqual(folded, ['leaf-1']);
    assert.deepEqual(focused, ['leaf-1']);
    assert.equal(opened.length, 1);
    assert.equal(opened[0].kind, 'browser');
    assert.equal(opened[0].url, 'https://example.test/a');
    assert.equal(opened[0].title, 'A');
    // A session that no pane shows has nowhere to open the tab.
    requestBrowserInMain({ sessionId: 'other', url: 'https://example.test/' });
    assert.equal(opened.length, 1);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

function frame(overrides = {}) {
  return {
    sessionId: 'p',
    seq: 1,
    frameId: 'f1',
    documentId: 'd1',
    webContentsId: 7,
    url: 'https://example.test/page',
    title: 'Page',
    loading: false,
    canGoBack: false,
    canGoForward: false,
    width: 100,
    height: 50,
    viewportWidth: 100,
    viewportHeight: 50,
    tabs: [{ id: 't', title: 'Page', url: 'https://example.test/page', active: true, loading: false, kind: 'page' }],
    ...overrides,
  };
}

function publish(pageFrame, next) {
  pageFrame.current = next;
  for (const resolve of pageFrame.waiters.splice(0)) resolve();
}

async function mountPane(props, pageFrame, extraApi = {}) {
  const controls = [];
  let delivered = 0;
  window.mixdogDesktop = {
    browserPageFrame: async () => {
      while (!pageFrame.current) await new Promise((resolve) => pageFrame.waiters.push(resolve));
      delivered += 1;
      return pageFrame.current;
    },
    browserPageMetadata: async () => pageFrame.current,
    browserPageControl: async (_id, action) => {
      controls.push(action);
    },
    browserSetActiveGuest: async () => {},
    browserPresentNative: async () => ({ enabled: false, shown: false }),
    openExternal: async () => {},
    ...extraApi,
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () =>
    root.render(
      React.createElement(BrowserPane, { active: true, foreground: true, focusAddressOnActivate: false, ...props })
    )
  );
  return {
    host,
    controls,
    delivered: () => delivered,
    unmount: async () => {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

test('main browser tab renders the nav row with a ⋯ menu and no dock header or footer', async () => {
  setUserAgent('Mozilla/5.0 Electron/30');
  const pageFrame = { current: frame() };
  const view = await mountPane(
    { sessionId: 'main-browser-a', mode: 'main', initialUrl: 'https://example.test/page' },
    pageFrame
  );
  try {
    await painted(view);
    assert.equal(view.host.querySelector('[data-dock-header]'), null);
    assert.equal(view.host.querySelector('.pane-footer-slot'), null);
    const toolbar = view.host.querySelector('.browser-pane-toolbar');
    assert.ok(toolbar);
    assert.ok(toolbar.querySelector('input'));
    const more = toolbar.querySelector('.dock-header-more');
    assert.ok(more, 'device view and system browser live in a ⋯ at the end of the nav row');
    assert.equal(toolbar.lastElementChild.contains(more), true);
    await act(async () => more.click());
    // The ⋯ menu is portalled to the document body.
    const labels = [...toolbar.ownerDocument.querySelectorAll('.dock-header-menu [role="menuitem"]')].map(
      (item) => item.textContent
    );
    assert.ok(
      labels.some((label) => label.startsWith('Device view')),
      'a submenu naming the current device'
    );
    assert.ok(labels.includes('Open in system browser'));
    assert.equal(labels.includes('Open in main tab'), false);
    assert.ok(view.host.querySelector('.browser-zoom-pill'));
  } finally {
    await view.unmount();
  }
});

test('a page in fullscreen gives the window back for an approval or a dialog of the app, and for nothing else', async () => {
  setUserAgent('Mozilla/5.0 Electron/30');
  window.Element.prototype.checkVisibility = function () {
    return !this.closest('[hidden]');
  };
  let tell;
  const left = [];
  const view = await mountPane(
    { sessionId: 'full', mode: 'main' },
    { current: frame() },
    {
      onBrowserFullscreenChanged: (listener) => {
        tell = listener;
        return () => {};
      },
      browserLeaveFullscreen: async (sessionId) => void left.push(sessionId),
    }
  );
  const put = (markup) => {
    const box = document.body.appendChild(document.createElement('div'));
    box.innerHTML = markup;
    return box;
  };
  const added = [put('<div hidden><section class="approval-prompt"></section></div>')];
  try {
    await painted(view);
    await act(async () => tell({ sessionId: 'full', active: true }));
    added.push(put('<section class="approval-prompt" data-settled="true"></section>'), put('<div role="tooltip"></div>'));
    await act(async () => {});
    assert.deepEqual(left, []);
    assert.equal(document.documentElement.dataset.pageFullscreen, '');
    for (const waiting of ['<section class="approval-prompt"></section>', '<div role="dialog" aria-modal="true"></div>']) {
      const asking = put(waiting);
      await waitFor(() => left.length > 0);
      assert.deepEqual(new Set(left.splice(0)), new Set(['full']));
      asking.remove();
      await act(async () => {});
      left.length = 0;
    }
    await act(async () => tell({ sessionId: 'full', active: false }));
    assert.equal(document.documentElement.dataset.pageFullscreen, undefined);
  } finally {
    for (const box of added) box.remove();
    await view.unmount();
  }
});

const navImportApi = { browserProfileImportSources: async () => [] };
const navProps = { sessionId: 'main-browser-nav', mode: 'main', initialUrl: 'https://example.test/page' };

test('the browser nav row ends with Import after the address field, then the ⋯ menu', async () => {
  setUserAgent('Mozilla/5.0 Electron/30');
  const view = await mountPane(navProps, { current: frame() }, navImportApi);
  try {
    await painted(view);
    const toolbar = view.host.querySelector('.browser-pane-toolbar');
    const kids = [...toolbar.children];
    const address = kids.findIndex((child) => child.querySelector('input') || child.matches('input'));
    const importAt = kids.findIndex((child) => child.classList.contains('browser-pane-import-button'));
    const moreAt = kids.findIndex(
      (child) => child.querySelector('.dock-header-more') || child.matches('.dock-header-more')
    );
    assert.ok(address >= 0 && importAt > address, 'Import follows the address field');
    assert.ok(moreAt > importAt, 'the ⋯ menu stays last');
    assert.ok(toolbar.querySelector('[aria-label="Forward"]'));
  } finally {
    await view.unmount();
  }
});

test('without an import source the nav row offers no Import button', async () => {
  setUserAgent('Mozilla/5.0 Electron/30');
  const view = await mountPane(navProps, { current: frame() });
  try {
    await painted(view);
    assert.equal(view.host.querySelector('.browser-pane-import-button'), null);
  } finally {
    await view.unmount();
  }
});

test('a narrow nav row hides Forward first, then Import; Back, Reload and the address stay', async (t) => {
  setUserAgent('Mozilla/5.0 Electron/30');
  t.mock.method(window.Element.prototype, 'getBoundingClientRect', function () {
    return {
      x: 0,
      y: 0,
      left: 0,
      top: 0,
      right: 120,
      bottom: 30,
      width: this.classList?.contains('browser-pane-toolbar') ? 120 : 0,
      height: 30,
    };
  });
  const view = await mountPane(navProps, { current: frame() }, navImportApi);
  try {
    await painted(view);
    const toolbar = view.host.querySelector('.browser-pane-toolbar');
    assert.equal(toolbar.querySelector('.browser-pane-import-button'), null);
    assert.equal(toolbar.querySelector('[aria-label="Forward"]'), null);
    assert.ok(toolbar.querySelector('[aria-label="Back"]') && toolbar.querySelector('[aria-label="Reload"]'));
    assert.ok(toolbar.querySelector('input'));
  } finally {
    await view.unmount();
  }
});
test('side browser shows a ⋯ with Open in main tab on desktop and hides it on phone/remote', async () => {
  setUserAgent('Mozilla/5.0 Electron/30');
  let view = await mountPane({ sessionId: 'conv-1' }, { current: frame() });
  try {
    await painted(view);
    assert.ok(view.host.querySelector('[data-dock-header]'));
    await act(async () => view.host.querySelector('.dock-header-more').click());
    const item = [...view.host.ownerDocument.querySelectorAll('.dock-header-menu [role="menuitem"]')].find(
      (entry) => entry.textContent === 'Open in main tab'
    );
    assert.ok(item);
    assert.equal(item.disabled, false);
  } finally {
    await view.unmount();
  }
  setUserAgent('Mozilla/5.0 (iPhone) AppleWebKit Mobile Safari');
  view = await mountPane({ sessionId: 'conv-1' }, { current: frame() });
  try {
    await painted(view);
    assert.equal(view.host.textContent.includes('Open in main tab'), false);
  } finally {
    await view.unmount();
  }
});

test('loading placeholder covers the surface until the first paint, then gives way', async () => {
  setUserAgent('Mozilla/5.0 Electron/30');
  const pageFrame = { current: null, waiters: [] };
  const view = await mountPane(
    { sessionId: 'main-browser-b', mode: 'main', initialUrl: 'https://example.test/page' },
    pageFrame
  );
  try {
    const placeholder = view.host.querySelector('.browser-pane-loading');
    assert.ok(placeholder, 'shown before the first paint');
    assert.equal(placeholder.querySelector('.progress-spinner') !== null, true);
    assert.equal(placeholder.textContent, 'example.test');
    publish(pageFrame, frame());
    await painted(view);
    assert.equal(view.host.querySelector('.browser-pane-loading'), null);
  } finally {
    await view.unmount();
  }
});

test('the loading placeholder never outlasts a slow first byte', async (t) => {
  setUserAgent('Mozilla/5.0 Electron/30');
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(window, 'setTimeout', (...args) => globalThis.setTimeout(...args));
  t.mock.method(window, 'clearTimeout', (id) => globalThis.clearTimeout(id));
  const pageFrame = { current: null, waiters: [] };
  const view = await mountPane(
    { sessionId: 'main-browser-slow', mode: 'main', initialUrl: 'https://slow.test/' },
    pageFrame
  );
  try {
    assert.ok(view.host.querySelector('.browser-pane-loading'), 'shown while nothing has arrived');
    await act(async () => void t.mock.timers.tick(1100));
    assert.equal(view.host.querySelector('.browser-pane-loading'), null, 'gives way after the fallback beat');
  } finally {
    await view.unmount();
  }
});

test('a load failure replaces the placeholder with the error state', async () => {
  setUserAgent('Mozilla/5.0 Electron/30');
  const pageFrame = { current: null, waiters: [] };
  const view = await mountPane(
    { sessionId: 'main-browser-c', mode: 'main', initialUrl: 'https://down.test/' },
    pageFrame
  );
  try {
    assert.ok(view.host.querySelector('.browser-pane-loading'));
    publish(pageFrame, frame({ url: 'https://down.test/', fault: 'ERR_NAME_NOT_RESOLVED', loading: false }));
    await painted(view);
    assert.equal(view.host.querySelector('.browser-pane-loading'), null);
    const failure = view.host.querySelector('.browser-pane-failure');
    assert.ok(failure);
    // The page's own cause is behind Show details, under the failed action.
    assert.match(failure.textContent, /Failed to load page/);
    await act(async () => failure.querySelector('[aria-expanded]').click());
    assert.match(failure.querySelector('.error-notice-details').textContent, /ERR_NAME_NOT_RESOLVED/);
  } finally {
    await view.unmount();
  }
});
