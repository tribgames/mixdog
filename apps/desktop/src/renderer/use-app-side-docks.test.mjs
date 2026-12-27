import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';
import { useAppSideDocks } from './use-app-side-docks.ts';
import { useSessionPaneSurfaces } from './use-session-pane-surfaces.ts';
import { useAppMobileBack } from './app-shell-mobile-back.ts';
import { __resetMobileBackForTest } from './mobile-back.ts';
import { sideFileKey, sideFileTabDirtyKey } from './side-file-tabs.ts';

const dom = new JSDOM('<!doctype html><div id="root"></div>', { url: 'https://mixdog.test/' });
dom.window.document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
for (const [key, value] of Object.entries({
  window: dom.window,
  document: dom.window.document,
  history: dom.window.history,
  localStorage: dom.window.localStorage,
  IS_REACT_ACT_ENVIRONMENT: true,
})) {
  Object.defineProperty(globalThis, key, { configurable: true, writable: true, value: dom.window[key] ?? value });
}
Object.defineProperty(globalThis, 'window', { configurable: true, writable: true, value: dom.window });

const session = (id) => ({ kind: 'session', id });
const leaf = (id, sessionId) => ({ type: 'leaf', id, tabs: [session(sessionId)], activeKey: `session:${sessionId}` });

const backProps = {
  sidebarOpen: false,
  applySidebarOpen: () => {},
  bottomPanelOpen: false,
  setBottomPanelOpen: () => {},
  settingsOpen: false,
  setSettingsOpen: () => {},
  commandSurface: null,
  closeCommandSurface: () => {},
  onboardingOpen: false,
  setOnboardingOpen: () => {},
  closeQuickAccess: () => {},
  pendingUnsavedClose: false,
  cancelPendingTabClose: () => {},
  updateDialogOpen: false,
  updaterState: { status: 'idle' },
  closeDesktopUpdate: () => {},
};

/** Mounts the real side-dock + mobile-back hooks the way the hub wires them. */
async function mountPhone({ leaves, focusedLeafId }) {
  const api = {};
  function Harness() {
    const sessionSurfaces = useSessionPaneSurfaces();
    const sideDocks = useAppSideDocks({
      paneWorkspace: { leaves, focusedLeafId },
      sessionSurfaces,
      applySidebarOpen: () => {},
    });
    const [menuOpen, setMenuOpen] = useState(false);
    Object.assign(api, { sessionSurfaces, sideDocks, setMenuOpen });
    useAppMobileBack({
      ...backProps,
      focusedPaneDockOpen: sideDocks.focusedPaneDockOpen,
      closeFocusedPaneDock: () => sideDocks.closePaneRightRegion(focusedLeafId),
      quickAccessMode: menuOpen ? 'commands' : null,
      closeQuickAccess: () => setMenuOpen(false),
    });
    return null;
  }
  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => root.render(React.createElement(Harness)));
  api.unmount = () => act(async () => root.unmount());
  api.displayedOpen = () => {
    const sessionId = leaves.find((candidate) => candidate.id === focusedLeafId).tabs[0].id;
    return Boolean(
      api.sessionSurfaces.sessionDiffs.get(sessionId) ||
        api.sessionSurfaces.sessionSideSurfaces.get(sessionId) ||
        api.sessionSurfaces.sessionPanelViews.get(sessionId) ||
        api.sideDocks.paneSideDocks.entryFor(focusedLeafId).open
    );
  };
  return api;
}

// Each test starts from an empty dock store and clean history state: a pane
// entry an earlier test left stored open would be restored on mount, and a
// disarmed sentinel left on history.state would be reused in place.
test.beforeEach(() => {
  dom.window.localStorage.clear();
  dom.window.history.replaceState(null, '');
  __resetMobileBackForTest();
});

const DOCK_KEY = 'mixdog.desktop.pane-side-dock.v1';

test('upgrade: with only the old pane-keyed store, open terminals migrate to the sessions their panes show', async () => {
  dom.window.localStorage.clear();
  const entry = (open, surface) => ({ open, view: null, surface, diff: null });
  dom.window.localStorage.setItem(
    DOCK_KEY,
    JSON.stringify({ L1: entry(true, 'terminal'), L2: entry(false, 'terminal'), L3: entry(true, '') })
  );
  const leaves = [leaf('L1', 's1'), leaf('L2', 's2'), leaf('L3', 's3')];
  const phone = await mountPhone({ leaves, focusedLeafId: 'L1' });
  try {
    assert.equal(phone.sessionSurfaces.sessionSideSurfaces.get('s1'), 'terminal');
    assert.equal(phone.sideDocks.focusedPaneDockOpen, true, 'the terminal dock is open again');
    assert.equal(phone.sessionSurfaces.sessionSideSurfaces.has('s2'), false, 'a dock closed on purpose stays closed');
    assert.equal(phone.sessionSurfaces.sessionSideSurfaces.has('s3'), false, 'no terminal to migrate');
    const stored = JSON.parse(dom.window.localStorage.getItem('mixdog.desktop.session-dock-surfaces.v1'));
    assert.deepEqual(stored, { s1: { surface: 'terminal' } }, 'the session-keyed store takes over');
  } finally {
    await act(async () => phone.sideDocks.closePaneRightRegion('L1'));
    await phone.unmount();
    dom.window.localStorage.clear();
  }
});

/** Mounts the side docks over a pane list the test can replace. */
async function mountPanes(initial, focusedLeafId = 'L1') {
  const api = {};
  function Harness() {
    const [state, setState] = useState({ leaves: initial, focusedLeafId });
    const sessionSurfaces = useSessionPaneSurfaces();
    const sideDocks = useAppSideDocks({ paneWorkspace: state, sessionSurfaces, applySidebarOpen: () => {} });
    Object.assign(api, {
      sessionSurfaces,
      sideDocks,
      setPanes: (leaves, focused = 'L1') => setState({ leaves, focusedLeafId: focused }),
    });
    return null;
  }
  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => root.render(React.createElement(Harness)));
  api.unmount = () => act(async () => root.unmount());
  return api;
}

const DRAFT = { kind: 'new', draftId: 'd1' };
const paneOf = (id, tabs, activeKey) => ({ type: 'leaf', id, tabs, activeKey });

test('access tokens never reach storage: a chat-link file stays live only, across tab switches and a split', async () => {
  const BOT = 'sess_home_lead';
  const tabs = [session('s1'), session(BOT)];
  const stored = () => dom.window.localStorage.getItem(DOCK_KEY) ?? '';
  const api = await mountPanes([paneOf('L1', tabs, 'session:s1')]);
  try {
    const pinned = { preview: false };
    await act(async () =>
      api.sideDocks.paneSideDocks.openFile('L1', 'C:/p', 'src/a.ts', undefined, undefined, undefined, pinned)
    );
    await act(async () =>
      api.sideDocks.paneSideDocks.openFile('L1', 'C:/tmp', 'image-9cb6a1.png', undefined, 'token-1', undefined, pinned)
    );
    const check = (step) => {
      assert.doesNotMatch(stored(), /accessToken|token-1|image-9cb6a1/, `${step}: no token file in storage`);
      assert.deepEqual(
        (JSON.parse(stored()).L1.files ?? []).map((file) => file.rel),
        ['src/a.ts'],
        `${step}: the project file is still stored`
      );
      assert.ok(
        api.sideDocks.paneSideDocks.entryFor('L1').files.some((file) => file.accessToken === 'token-1'),
        `${step}: the live entry keeps the linked file`
      );
    };
    check('opened');
    await act(async () => api.setPanes([paneOf('L1', tabs, `session:${BOT}`)]));
    await act(async () => api.setPanes([paneOf('L1', tabs, 'session:s1')]));
    check('tab switches');
    await act(async () => api.setPanes([paneOf('L1', tabs, 'session:s1'), paneOf('L2', [DRAFT], 'new:d1')]));
    check('split');
  } finally {
    await api.unmount();
  }
});

test('unsaved file tabs follow their tab to another pane and are never released', async () => {
  const BOT = 'sess_home_agent-marketer';
  const files = (leafId) => (api.sideDocks.paneSideDocks.entryFor(leafId).files ?? []).map((entry) => entry.rel);
  const markDirty = (leafId) => {
    api.sideDocks.paneSideDocks.dirtyKeysRef.current = new Set(
      (api.sideDocks.paneSideDocks.entryFor(leafId).files ?? []).map((entry) => sideFileTabDirtyKey(sideFileKey(entry)))
    );
  };
  const api = await mountPanes([
    paneOf('L1', [session('s1'), session(BOT)], 'session:s1'),
    paneOf('L2', [session('s2')], 'session:s2'),
  ]);
  try {
    await act(async () => api.sideDocks.paneSideDocks.openFile('L1', 'C:/p', 'draft.ts'));
    markDirty('L1');
    // s1's tab moves to L2: its unsaved file goes along.
    await act(async () =>
      api.setPanes(
        [paneOf('L1', [session(BOT)], `session:${BOT}`), paneOf('L2', [session('s2'), session('s1')], 'session:s1')],
        'L2'
      )
    );
    assert.deepEqual(files('L1'), []);
    assert.deepEqual(files('L2'), ['draft.ts']);
    // s1's last tab closes: the unsaved file is not released.
    await act(async () => api.setPanes([paneOf('L2', [session('s2')], 'session:s2')], 'L2'));
    const kept = api.sideDocks.paneSideDocks.entryFor('L2');
    const rels = [kept, ...Object.values(kept.held ?? {})].flatMap((part) => (part.files ?? []).map((f) => f.rel));
    assert.deepEqual(rels, ['draft.ts']);
  } finally {
    await api.unmount();
  }
});
