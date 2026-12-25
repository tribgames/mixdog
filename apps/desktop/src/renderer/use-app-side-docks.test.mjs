import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';
import { useAppSideDocks } from './use-app-side-docks.ts';
import { useSessionPaneSurfaces } from './use-session-pane-surfaces.ts';
import { useAppMobileBack } from './app-shell-mobile-back.ts';
import { __resetMobileBackForTest } from './mobile-back.ts';
import { useSideViewSelection } from './app-shell-side-views.ts';
import { sideFileKey, sideFileTabDirtyKey } from './side-file-tabs.ts';
import { paneDockEntryForSession } from './session-side-surface-policy.ts';
import {
  applyVisualizeEvent,
  onVisualizeRevealRequested,
  reopenVisualizeTargets,
  revealVisualizeTab,
  setVisualizePanelOnScreen,
  visualizeUpdatedTabs,
} from './visualize-store.ts';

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
const diff = { kind: 'diff', project: 'C:/p', rel: 'src/a.ts', source: 'session' };

function afterPopState(trigger) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('popstate never arrived')), 2_000);
    const once = () => {
      clearTimeout(timer);
      dom.window.removeEventListener('popstate', once);
      setTimeout(resolve, 0);
    };
    dom.window.addEventListener('popstate', once);
    trigger();
  });
}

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

function installWatchers() {
  const watchers = [];
  const activation = { isActive: true };
  dom.window.CloseWatcher = class {
    onclose = null;
    destroyed = false;
    closed = false;
    constructor() {
      watchers.push(this);
    }
    destroy() {
      this.destroyed = true;
    }
  };
  Object.defineProperty(dom.window.navigator, 'userActivation', { configurable: true, value: activation });
  const live = () => watchers.filter((watcher) => !watcher.destroyed && !watcher.closed);
  return {
    watchers,
    activation,
    live,
    pressBack() {
      const current = live().at(-1);
      assert.ok(current, 'expected an active CloseWatcher');
      current.closed = true;
      current.onclose?.();
    },
    uninstall() {
      delete dom.window.CloseWatcher;
      delete dom.window.navigator.userActivation;
    },
  };
}

const LEAVES = [leaf('L1', 's1')];

// Each test starts from an empty dock store and clean history state: a pane
// entry an earlier test left stored open would be restored on mount, and a
// disarmed sentinel left on history.state would be reused in place.
test.beforeEach(() => {
  dom.window.localStorage.clear();
  dom.window.history.replaceState(null, '');
  __resetMobileBackForTest();
});

/** Hardware back on the history path, then let React settle the close. */
async function back() {
  await act(async () => {
    await afterPopState(() => dom.window.history.back());
  });
}

test('history path: a session diff that never touched the pane entry closes on back', async () => {
  const phone = await mountPhone({ leaves: LEAVES, focusedLeafId: 'L1' });
  try {
    assert.equal(phone.sideDocks.focusedPaneDockOpen, false);
    await act(async () => phone.sessionSurfaces.setSessionDiff('s1', diff));
    assert.equal(phone.sideDocks.paneSideDocks.entryFor('L1').open, false, 'the pane entry stays closed');
    assert.equal(phone.sideDocks.focusedPaneDockOpen, true, 'back must see the displayed dock');

    await back();
    assert.equal(phone.sessionSurfaces.sessionDiffs.has('s1'), false);
    assert.equal(phone.sideDocks.focusedPaneDockOpen, false);
  } finally {
    await phone.unmount();
  }
});

test('history path: visualize opened by the agent (no activation) closes on back', async () => {
  const phone = await mountPhone({ leaves: LEAVES, focusedLeafId: 'L1' });
  try {
    await act(async () => {
      phone.sessionSurfaces.setSessionSideSurface('s1', null);
      phone.sessionSurfaces.setSessionPanelView('s1', 'visualize');
    });
    assert.equal(phone.sideDocks.focusedPaneDockOpen, true);

    await back();
    assert.equal(phone.sessionSurfaces.sessionPanelViews.has('s1'), false);
    assert.equal(phone.displayedOpen(), false);
  } finally {
    await phone.unmount();
  }
});

test('history path: a menu inside the dock closes first, then the dock', async () => {
  const phone = await mountPhone({ leaves: LEAVES, focusedLeafId: 'L1' });
  try {
    await act(async () => phone.sessionSurfaces.setSessionSideSurface('s1', 'terminal'));
    await act(async () => phone.setMenuOpen(true));

    await back();
    assert.equal(phone.sideDocks.focusedPaneDockOpen, true, 'first back only closes the menu');

    await back();
    assert.equal(phone.displayedOpen(), false, 'second back folds the dock');
  } finally {
    await phone.unmount();
  }
});

test('back folds the dock of the focused pane, not the first one', async () => {
  const leaves = [leaf('L1', 's1'), leaf('L2', 's2')];
  const phone = await mountPhone({ leaves, focusedLeafId: 'L2' });
  try {
    await act(async () => phone.sessionSurfaces.setSessionDiff('s2', diff));
    assert.equal(phone.sideDocks.focusedPaneDockOpen, true);

    await back();
    assert.equal(phone.sessionSurfaces.sessionDiffs.has('s2'), false);
    assert.equal(phone.sideDocks.focusedPaneDockOpen, false);
  } finally {
    await phone.unmount();
  }
});

const DOCK_KEY = 'mixdog.desktop.pane-side-dock.v1';

test('reload: a terminal comes back by the session that opened it, never by the pane', async () => {
  dom.window.localStorage.clear();
  const entry = (open, surface) => ({ open, view: null, surface, diff: null });
  // The pane L1 was left open on a terminal, but session s1 (now shown in
  // L2) opened it; s2, now shown in L1, never did.
  dom.window.localStorage.setItem(DOCK_KEY, JSON.stringify({ L1: entry(true, 'terminal'), L2: entry(false, '') }));
  dom.window.localStorage.setItem(
    'mixdog.desktop.session-dock-surfaces.v1',
    JSON.stringify({ s1: { surface: 'terminal' }, s9: { surface: 'browser' } })
  );
  const leaves = [leaf('L1', 's2'), leaf('L2', 's1')];
  const phone = await mountPhone({ leaves, focusedLeafId: 'L2' });
  try {
    assert.equal(phone.sessionSurfaces.sessionSideSurfaces.get('s1'), 'terminal');
    assert.equal(phone.sideDocks.focusedPaneDockOpen, true, 'the displayed dock is the terminal');
    assert.equal(
      phone.sessionSurfaces.sessionSideSurfaces.has('s2'),
      false,
      'no shell for a session that never opened one'
    );
    assert.equal(phone.sessionSurfaces.sessionSideSurfaces.has('s9'), false, 'a browser is not restored');
    const stored = JSON.parse(dom.window.localStorage.getItem('mixdog.desktop.session-dock-surfaces.v1'));
    assert.deepEqual(stored, { s1: { surface: 'terminal' } });
  } finally {
    await act(async () => phone.sideDocks.closePaneRightRegion('L2'));
    await phone.unmount();
    dom.window.localStorage.clear();
  }
});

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

test('a remembered view another session kind owns is neither stored nor shown', async () => {
  dom.window.localStorage.clear();
  // The pane remembers Routines (a home thread's view) and is folded; the
  // coding session it shows now has no Routines.
  dom.window.localStorage.setItem(
    DOCK_KEY,
    JSON.stringify({ L1: { open: false, view: 'routines', surface: '', diff: null } })
  );
  const phone = await mountPhone({ leaves: LEAVES, focusedLeafId: 'L1' });
  try {
    await act(async () => phone.sideDocks.toggleDock());
    assert.notEqual(phone.sessionSurfaces.sessionPanelViews.get('s1'), 'routines');
    const view = phone.sideDocks.paneSideDocks.entryFor('L1').view;
    assert.notEqual(view, 'routines', 'the dock opens on a view this tab has');
  } finally {
    await act(async () => phone.sideDocks.closePaneRightRegion('L1'));
    await phone.unmount();
    dom.window.localStorage.clear();
  }
});

test('CloseWatcher path: a user-opened dock closes through its watcher', async () => {
  const { live, uninstall } = installWatchers();
  const phone = await mountPhone({ leaves: LEAVES, focusedLeafId: 'L1' });
  try {
    const state = dom.window.history.state;
    await act(async () => phone.sessionSurfaces.setSessionSideSurface('s1', 'terminal'));
    assert.equal(live().length, 1);
    assert.equal(dom.window.history.state, state, 'user opens never touch history');

    await act(async () => live()[0].onclose());
    assert.equal(phone.displayedOpen(), false);
  } finally {
    await phone.unmount();
    uninstall();
  }
});

test('CloseWatcher path: an agent-opened visualize dock (no activation) uses the single free CloseWatcher', async () => {
  const { live, activation, pressBack, uninstall } = installWatchers();
  const phone = await mountPhone({ leaves: LEAVES, focusedLeafId: 'L1' });
  try {
    const state = dom.window.history.state;
    activation.isActive = false;
    await act(async () => phone.sessionSurfaces.setSessionPanelView('s1', 'visualize'));
    assert.equal(live().length, 1, 'single free CloseWatcher works without transient activation');
    assert.equal(dom.window.history.state, state, 'CloseWatcher path never touches history');

    await act(async () => pressBack());
    assert.equal(phone.displayedOpen(), false);
    assert.equal(live().length, 0);
  } finally {
    await phone.unmount();
    uninstall();
  }
});

test('file tabs opened beside a session stay with it: a bot chat in the same pane shows no foreign panel', async () => {
  const BOT = 'sess_home_agent-marketer';
  const pane = (active) => ({
    type: 'leaf',
    id: 'L1',
    tabs: [session('s1'), session(BOT)],
    activeKey: `session:${active}`,
  });
  const api = {};
  function Harness() {
    const [leaves, setLeaves] = useState([pane('s1')]);
    const sessionSurfaces = useSessionPaneSurfaces();
    const sideDocks = useAppSideDocks({
      paneWorkspace: { leaves, focusedLeafId: 'L1' },
      sessionSurfaces,
      applySidebarOpen: () => {},
    });
    Object.assign(api, { sessionSurfaces, sideDocks, show: (id) => setLeaves([pane(id)]) });
    return null;
  }
  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => root.render(React.createElement(Harness)));
  try {
    // A chat file link in s1 opens the image in the pane's side dock.
    await act(async () => api.sideDocks.paneSideDocks.openFile('L1', 'C:/p', 'image-9cb6.png'));
    assert.equal(api.sideDocks.focusedPaneDockOpen, true);

    await act(async () => api.show(BOT));
    assert.equal(api.sideDocks.focusedPaneDockOpen, false, "the bot chat shows no panel of s1's");

    await act(async () => api.show('s1'));
    assert.equal(api.sideDocks.focusedPaneDockOpen, true, 'back on s1 its file returns');

    // The bot's own panel opens and closes over the pane without touching s1's file.
    await act(async () => api.show(BOT));
    await act(async () => api.sideDocks.toggleDock());
    assert.equal(api.sideDocks.focusedPaneDockOpen, true, "the bot's toggle opens its own panel");
    await act(async () => api.sideDocks.toggleDock());
    assert.equal(api.sideDocks.focusedPaneDockOpen, false);
    await act(async () => api.show('s1'));
    assert.equal(api.sideDocks.focusedPaneDockOpen, true);
    assert.equal(api.sideDocks.paneSideDocks.entryFor('L1').surface, 'file', "s1's file is still in front for s1");
  } finally {
    await act(async () => root.unmount());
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

test('a sub-agent panel folded by the dock toggle comes back with the next toggle', async () => {
  const api = await mountPanes([leaf('L1', 's1')]);
  try {
    await act(async () => {
      api.sessionSurfaces.showAgentSessionPanel('s1', { sessionId: 'sub', title: 'Worker' });
      api.sideDocks.paneSideDocks.select('L1', 'agent-session');
    });
    assert.equal(api.sideDocks.focusedPaneDockOpen, true);
    await act(async () => api.sideDocks.toggleDock());
    assert.equal(api.sideDocks.focusedPaneDockOpen, false);
    await act(async () => api.sideDocks.toggleDock());
    assert.equal(api.sideDocks.focusedPaneDockOpen, true);
    assert.equal(api.sessionSurfaces.sessionPanelViews.get('s1'), 'agent-session');
    assert.deepEqual(api.sessionSurfaces.agentSessionPanels.get('s1'), { sessionId: 'sub', title: 'Worker' });
  } finally {
    if (api.sideDocks.focusedPaneDockOpen) await act(async () => api.sideDocks.toggleDock());
    await api.unmount();
  }
});

test("a toggle on a draft or another session never overwrites the owner's file", async () => {
  const tabs = [session('s1'), session('s2'), DRAFT];
  const api = await mountPanes([paneOf('L1', tabs, 'session:s1')]);
  try {
    await act(async () => api.sideDocks.paneSideDocks.openFile('L1', 'C:/p', 'image-9cb6.png'));
    const owned = ownerSide(api.sideDocks.paneSideDocks.entryFor('L1'), 's1');
    for (const key of ['new:d1', 'session:s2']) {
      await act(async () => api.setPanes([paneOf('L1', tabs, key)]));
      await act(async () => api.sideDocks.toggleDock());
      assert.deepEqual(
        ownerSide(api.sideDocks.paneSideDocks.entryFor('L1'), 's1'),
        owned,
        `${key}'s toggle leaves s1's side as s1 left it`
      );
      if (api.sideDocks.focusedPaneDockOpen) await act(async () => api.sideDocks.toggleDock());
      assert.equal(api.sideDocks.focusedPaneDockOpen, false);
      assert.deepEqual(
        ownerSide(api.sideDocks.paneSideDocks.entryFor('L1'), 's1'),
        owned,
        `${key}'s close leaves it too`
      );
    }
    await act(async () => api.setPanes([paneOf('L1', tabs, 'session:s1')]));
    assert.equal(api.sideDocks.focusedPaneDockOpen, true, 's1 gets its file back');
    assert.equal(api.sideDocks.paneSideDocks.entryFor('L1').surface, 'file');
  } finally {
    await api.unmount();
  }
});

test("an owned file follows its session's tab to another pane and is released when the session's tab closes", async () => {
  const BOT = 'sess_home_agent-marketer';
  const api = await mountPanes([
    paneOf('L1', [session('s1'), session(BOT)], 'session:s1'),
    paneOf('L2', [session('s2')], 'session:s2'),
  ]);
  try {
    await act(async () => api.sideDocks.paneSideDocks.openFile('L1', 'C:/p', 'image-9cb6.png'));
    // s1's tab moves to L2: its file goes with it, L1 lets it go.
    await act(async () =>
      api.setPanes(
        [paneOf('L1', [session(BOT)], `session:${BOT}`), paneOf('L2', [session('s2'), session('s1')], 'session:s1')],
        'L2'
      )
    );
    assert.equal(api.sideDocks.focusedPaneDockOpen, true, 's1 shows its file in its new pane');
    assert.equal(api.sideDocks.paneSideDocks.entryFor('L2').owner, 's1');
    assert.equal(api.sideDocks.paneSideDocks.entryFor('L1').files, undefined, 'the old pane holds nothing of s1');
    assert.equal(api.sideDocks.paneSideDocks.entryFor('L1').owner, undefined);
    // s1's tab closes: the owned file is released, not stranded behind a session no tab shows.
    await act(async () =>
      api.setPanes([paneOf('L1', [session(BOT)], `session:${BOT}`), paneOf('L2', [session('s2')], 'session:s2')], 'L2')
    );
    const released = api.sideDocks.paneSideDocks.entryFor('L2');
    assert.equal(released.owner, undefined);
    assert.equal(released.files, undefined);
    assert.equal(released.surface, '');
    assert.equal(api.sideDocks.focusedPaneDockOpen, false);
    assert.equal(JSON.parse(dom.window.localStorage.getItem(DOCK_KEY)).L2.owner, undefined, 'nothing owned persists');
  } finally {
    await api.unmount();
  }
});

test("an agent's Visualize open at its turn's end leaves another view the user has open, and only marks its tab", async (t) => {
  dom.window.document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
  const tabs = [session('s1'), session('s2')];
  const api = await mountPanes([paneOf('L1', tabs, 'session:s1')]);
  dom.window.mixdogDesktop = {
    visualizeCommand: async () => undefined,
    readActivityRailPins: () => new Promise(() => {}),
    subscribeActivityRailPins: () => () => {},
  };
  const reveals = [];
  const stop = onVisualizeRevealRequested((sessionId) => reveals.push(sessionId));
  t.after(async () => {
    stop();
    dom.window.document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
    delete dom.window.mixdogDesktop;
    await api.unmount();
  });
  const visual = (id) => ({ id, label: id, kind: 'html', panes: [{ target: `${id}.html` }], versions: [{ n: 1 }] });
  const turnEnd = async (tab = 'v1') => {
    const state = { sessionId: 's1', tabs: [visual('v1'), visual('v2')], active: tab };
    await act(async () => applyVisualizeEvent({ sessionId: 's1', state, reveal: true, tab }));
    return reveals.splice(0);
  };
  const { sessionSurfaces: surfaces } = api;
  const dock = () => api.sideDocks.paneSideDocks;

  assert.deepEqual(await turnEnd(), ['s1'], 'shown with the panel closed');
  await act(async () => surfaces.setSessionPanelView('s1', 'visualize'));
  assert.deepEqual(await turnEnd('v2'), ['s1'], 'shown with the panel on Visualize');
  await act(async () => setVisualizePanelOnScreen('s1', true));
  await act(async () => setVisualizePanelOnScreen('s1', false));
  await act(async () => revealVisualizeTab('s1', 'v1'));
  reveals.length = 0;
  await act(async () => surfaces.setSessionPanelView('s1', null));

  const views = {
    browser: [() => surfaces.setSessionSideSurface('s1', 'browser'), () => surfaces.setSessionSideSurface('s1', null)],
    changes: [() => surfaces.setSessionPanelView('s1', 'session-diff'), () => surfaces.setSessionPanelView('s1', null)],
    file: [() => dock().openFile('L1', 'C:/p', 'a.ts'), () => dock().closeFile('L1')],
  };
  for (const [name, [open, close]] of Object.entries(views)) {
    await act(async () => open());
    assert.deepEqual(await turnEnd(), [], `${name} stays in front`);
    assert.deepEqual([...visualizeUpdatedTabs('s1')], ['v1'], `${name}: the tab is marked`);
    await act(async () => api.setPanes([paneOf('L1', tabs, 'session:s2')]));
    assert.deepEqual(await turnEnd(), [], `${name} also comes back in front with its session`);
    await act(async () => api.setPanes([paneOf('L1', tabs, 'session:s1')]));
    await act(async () => revealVisualizeTab('s1', 'v1'));
    assert.deepEqual(reveals.splice(0), ['s1'], `${name}: the user's own open shows`);
    assert.deepEqual([...visualizeUpdatedTabs('s1')], []);
    await act(async () => close());
    await act(async () => dock().setOpen('L1', false));
  }

  await act(async () => surfaces.setSessionSideSurface('s1', 'browser'));
  await act(async () => reopenVisualizeTargets('s1', 'gone', ['v3.html']));
  const state = { sessionId: 's1', tabs: [visual('v1'), visual('v3')], active: 'v3' };
  await act(async () => applyVisualizeEvent({ sessionId: 's1', state, reveal: true, tab: 'v3' }));
  assert.deepEqual(reveals.splice(0), ['s1'], 'a card of a closed tab the user pressed shows once it opened');

  assert.deepEqual(await turnEnd('v1'), []);
  await act(async () => revealVisualizeTab('s1', 'v2'));
  await act(async () => setVisualizePanelOnScreen('s1', true));
  assert.deepEqual([...visualizeUpdatedTabs('s1')], ['v1'], 'the mark stays until its own tab is viewed');
  await act(async () => setVisualizePanelOnScreen('s1', false));
});

test('a first visual marked while hidden loses its mark once the panel shows it', () => {
  applyVisualizeEvent({
    sessionId: 'first',
    state: { sessionId: 'first', tabs: [{ id: 'v1', label: 'a', panes: [], versions: [{ n: 1 }] }], active: null },
    updated: 'v1',
  });
  applyVisualizeEvent({
    sessionId: 'first',
    state: { sessionId: 'first', tabs: [{ id: 'v1', label: 'a', panes: [], versions: [{ n: 1 }] }], active: 'v1' },
  });
  assert.deepEqual([...visualizeUpdatedTabs('first')], ['v1']);
  setVisualizePanelOnScreen('first', true);
  assert.deepEqual([...visualizeUpdatedTabs('first')], []);
  setVisualizePanelOnScreen('first', false);
});

/** Mounts the side docks with the real header selection (useSideViewSelection) over one pane. */
async function mountHeader(tabs) {
  const api = {};
  function Harness() {
    const [leaves, setLeaves] = useState([paneOf('L1', tabs, 'session:s1')]);
    const sessionSurfaces = useSessionPaneSurfaces();
    const sideDocks = useAppSideDocks({
      paneWorkspace: { leaves, focusedLeafId: 'L1' },
      sessionSurfaces,
      applySidebarOpen: () => {},
    });
    const selectView = useSideViewSelection({
      sideOf: sideDocks.workbenchSideLayout.sideOf,
      groupFor: sideDocks.workbenchSideLayout.groupFor,
      showInSidePanel: sideDocks.sideViewPlaces.showInSidePanel,
      showAtHome: sideDocks.workbenchSideLayout.showAtHome,
      selectDock: sideDocks.paneSideDocks.select,
      activeSideViews: sideDocks.activeSideViews,
      setActiveSideViews: sideDocks.setActiveSideViews,
      sidebarOpen: false,
      applySidebarOpen: () => {},
      closeSidebarPanels: () => {},
      mountSidebarPanel: () => {},
      trackSidebarPanelModule: () => {},
      refreshProjects: async () => {},
      paneLeavesRef: { current: leaves },
      focusedLeafIdRef: { current: 'L1' },
      paneLeaves: leaves,
      focusedLeafId: 'L1',
      browserSurfaces: sessionSurfaces.browserSurfaces,
      pendingBrowserAutoReveal: sessionSurfaces.pendingBrowserAutoReveal,
      setSessionSideSurface: sessionSurfaces.setSessionSideSurface,
      setSessionPanelView: sessionSurfaces.setSessionPanelView,
    });
    Object.assign(api, { sideDocks, selectView, show: (key) => setLeaves([paneOf('L1', tabs, key)]) });
    return null;
  }
  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => root.render(React.createElement(Harness)));
  api.unmount = () => act(async () => root.unmount());
  api.entry = () => api.sideDocks.paneSideDocks.entryFor('L1');
  return api;
}

/** The pane entry's side its owner sees: the parts a non-owner must not change. */
const ownerSide = (entry, owner) => {
  const seen = paneDockEntryForSession(entry, owner);
  return {
    open: seen.open,
    surface: seen.surface,
    files: seen.files,
    activeFile: seen.activeFile,
    folder: seen.folder,
    diff: seen.diff,
    owner: seen.owner,
  };
};

test("the header buttons on another session never replace the owner's file", async () => {
  const api = await mountHeader([session('s1'), session('s2')]);
  try {
    await act(async () => api.sideDocks.paneSideDocks.openFile('L1', 'C:/p', 'image-9cb6.png'));
    const owned = ownerSide(api.entry(), 's1');
    await act(async () => api.show('session:s2'));
    for (const view of ['visualize', 'terminal']) {
      await act(async () => api.selectView(view, 'L1'));
      assert.equal(api.sideDocks.focusedPaneDockOpen, true, `s2's ${view} shows from its own session`);
      assert.deepEqual(ownerSide(api.entry(), 's1'), owned, `s2's ${view} leaves s1's side as it was`);
    }
    await act(async () => api.show('session:s1'));
    assert.equal(api.sideDocks.focusedPaneDockOpen, true);
    assert.deepEqual(ownerSide(api.entry(), 's1'), owned, "s1's file is back in front, unchanged");
    assert.equal(api.entry().surface, 'file');
  } finally {
    await api.unmount();
  }
});

test("a pane-level view picked on another session opens there; the owner's file comes back in front", async () => {
  const { usePaneSideDocks } = await import('./pane-side-dock-state.ts');
  const GROUPS = [['session-diff'], ['visualize'], ['browser'], ['terminal'], ['pull-requests']];
  const api = {};
  function Harness() {
    const [shown, setShown] = useState('s1');
    const docks = usePaneSideDocks({
      leafIds: ['L1'],
      groups: GROUPS,
      sessionOf: () => shown,
      paneSessions: { L1: ['s1', 's2'] },
    });
    Object.assign(api, { docks, shown, show: setShown });
    return null;
  }
  const mount = async () => {
    const root = createRoot(dom.window.document.getElementById('root'));
    await act(async () => root.render(React.createElement(Harness)));
    return () => act(async () => root.unmount());
  };
  const seen = () => paneDockEntryForSession(api.docks.entryFor('L1'), api.shown);
  let unmount = await mount();
  try {
    await act(async () => api.docks.openFile('L1', 'C:/p', 'image-9cb6.png'));
    const owned = ownerSide(api.docks.entryFor('L1'), 's1');
    assert.equal(seen().surface, 'file');

    await act(async () => api.show('s2'));
    assert.equal(seen().open, false, "s2 sees nothing of s1's");
    // The header pick on s2 opens the pane-level view for s2.
    await act(async () => api.docks.select('L1', 'pull-requests'));
    assert.equal(seen().open, true, 'Pull Requests opens for s2');
    assert.equal(seen().view, 'pull-requests');
    assert.equal(seen().surface, '');
    assert.deepEqual(api.docks.entryFor('L1').files, owned.files, "s1's file tabs stay mounted behind it");

    await act(async () => api.show('s1'));
    assert.deepEqual(ownerSide(api.docks.entryFor('L1'), 's1'), owned, "s1's file is back in front, unchanged");
    assert.equal(api.docks.entryFor('L1').surface, 'file', 'restored in the stored entry, not only on screen');

    await act(async () => api.show('s2'));
    assert.equal(seen().open, true, 'Pull Requests is still open for s2');
    assert.equal(seen().view, 'pull-requests');
    assert.equal(seen().surface, '');

    // A restart keeps both fronts: s2's pane-level view and s1's file.
    await unmount();
    unmount = await mount();
    assert.equal(api.shown, 's1');
    assert.deepEqual(ownerSide(api.docks.entryFor('L1'), 's1'), owned, "after a restart s1's file is in front");
    await act(async () => api.show('s2'));
    assert.equal(seen().open, true);
    assert.equal(seen().view, 'pull-requests');
    // s2 folds its view; s1's file is untouched by that.
    await act(async () => api.docks.toggle('L1'));
    assert.equal(seen().open, false);
    await act(async () => api.show('s1'));
    assert.deepEqual(ownerSide(api.docks.entryFor('L1'), 's1'), owned);
  } finally {
    await unmount();
  }
});

test('a file opened from a chat link outside the project (access token) survives tab switches', async () => {
  const BOT = 'sess_home_lead';
  const tabs = [session('s1'), session(BOT)];
  const api = await mountPanes([paneOf('L1', tabs, 'session:s1')]);
  try {
    await act(async () =>
      api.sideDocks.paneSideDocks.openFile('L1', 'C:/tmp', 'image-9cb6a1.png', undefined, 'token-1')
    );
    const opened = api.sideDocks.paneSideDocks.entryFor('L1').files;
    await act(async () => api.setPanes([paneOf('L1', tabs, `session:${BOT}`)]));
    assert.equal(api.sideDocks.focusedPaneDockOpen, false);
    await act(async () => api.setPanes([paneOf('L1', tabs, 'session:s1')]));
    assert.equal(api.sideDocks.focusedPaneDockOpen, true, "s1's linked file is back in front");
    assert.deepEqual(api.sideDocks.paneSideDocks.entryFor('L1').files, opened);
    assert.equal(api.sideDocks.paneSideDocks.entryFor('L1').surface, 'file');
    // Splitting and moving s1's tab to the new pane re-shapes the panes: the
    // linked file is live state, so it follows s1 instead of being dropped.
    await act(async () => api.setPanes([paneOf('L1', tabs, 'session:s1'), paneOf('L2', [DRAFT], 'new:d1')]));
    assert.deepEqual(api.sideDocks.paneSideDocks.entryFor('L1').files, opened, 'a split keeps the linked file');
    await act(async () =>
      api.setPanes([paneOf('L1', [session(BOT)], `session:${BOT}`), paneOf('L2', [DRAFT, session('s1')], 'session:s1')])
    );
    assert.deepEqual(api.sideDocks.paneSideDocks.entryFor('L2').files, opened, 'the linked file followed s1');
    assert.equal(api.sideDocks.paneSideDocks.entryFor('L2').surface, 'file');
    assert.equal(api.sideDocks.paneSideDocks.entryFor('L1').files?.length ?? 0, 0, 'L1 released it');
  } finally {
    await api.unmount();
  }
});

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

test('CloseWatcher path: dock + menu close one layer per back', async () => {
  const { live, pressBack, uninstall } = installWatchers();
  const phone = await mountPhone({ leaves: LEAVES, focusedLeafId: 'L1' });
  try {
    await act(async () => phone.sessionSurfaces.setSessionSideSurface('s1', 'terminal'));
    await act(async () => phone.setMenuOpen(true));
    assert.equal(live().length, 1);

    await act(async () => pressBack());
    assert.equal(phone.sideDocks.focusedPaneDockOpen, true);
    assert.equal(live().length, 1);

    await act(async () => pressBack());
    assert.equal(phone.displayedOpen(), false);
    assert.equal(live().length, 0);
  } finally {
    await phone.unmount();
    uninstall();
  }
});
