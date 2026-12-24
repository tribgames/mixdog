// The window's side docks with the real layout and selection, a pane that answers for its panel's room.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { useSideViewSelection } from './app-shell-side-views.ts';
import { registerSessionRailRoom } from './session-rail-layout.ts';
import { getSessionPanelShown, setSessionPanelShown } from './side-panel-preferences.ts';
import { sideViewHost } from './side-view-groups.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { useAppSideDocks } from './use-app-side-docks.ts';
import { useSessionPaneSurfaces } from './use-session-pane-surfaces.ts';

const LEAVES = [{ type: 'leaf', id: 'L1', tabs: [{ kind: 'session', id: 's1' }], activeKey: 'session:s1' }];

async function launch(t) {
  const { root } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'Event'],
  });
  window.mixdogDesktop = {
    readActivityRailPins: async () => null,
    updateActivityRailPins: async (pins) => ({ pins, revision: 1 }),
    subscribeActivityRailPins: () => () => {},
  };
  const app = { room: 'free', sidebarOpen: false };
  const release = registerSessionRailRoom('L1', () => app.room);
  t.after(release);
  function App() {
    const [, rerender] = React.useState(0);
    const applySidebarOpen = (open) => {
      app.sidebarOpen = open;
      rerender((count) => count + 1);
    };
    const surfaces = useSessionPaneSurfaces();
    const docks = useAppSideDocks({
      paneWorkspace: { leaves: LEAVES, focusedLeafId: 'L1' },
      sessionSurfaces: surfaces,
      applySidebarOpen,
    });
    const select = useSideViewSelection({
      sideOf: docks.workbenchSideLayout.sideOf,
      groupFor: docks.workbenchSideLayout.groupFor,
      showInSidePanel: docks.sideViewPlaces.showInSidePanel,
      showAtHome: docks.workbenchSideLayout.showAtHome,
      selectDock: docks.paneSideDocks.select,
      activeSideViews: docks.activeSideViews,
      setActiveSideViews: docks.setActiveSideViews,
      sidebarOpen: app.sidebarOpen,
      applySidebarOpen,
      closeSidebarPanels() {},
      mountSidebarPanel() {},
      trackSidebarPanelModule() {},
      refreshProjects: async () => {},
      paneLeavesRef: { current: LEAVES },
      focusedLeafIdRef: { current: 'L1' },
      paneLeaves: LEAVES,
      focusedLeafId: 'L1',
      browserSurfaces: surfaces.browserSurfaces,
      pendingBrowserAutoReveal: surfaces.pendingBrowserAutoReveal,
      setSessionSideSurface: surfaces.setSessionSideSurface,
      setSessionPanelView: surfaces.setSessionPanelView,
      dockOpenGate: { module: { peek: () => true, load: async () => {} }, waits: () => false },
      searchOpenGate: { module: { peek: () => true, load: async () => {} }, waits: () => false },
    });
    Object.assign(app, { docks, surfaces, select });
    return null;
  }
  await act(async () => root.render(React.createElement(App)));
  return {
    app,
    run: (change) => act(async () => void change(app.docks.sideViewPlaces, app)),
    layout: () => app.docks.workbenchSideLayout.layout,
    left: () => app.docks.activeSideViews.left,
    dockTerminal: () => app.surfaces.sessionSideSurfaces.get('s1') ?? null,
    end: () => act(async () => root.unmount()),
  };
}

test('the terminal moved to the side panel leaves the docks, and opens there after that', async (t) => {
  const { app, run, layout, dockTerminal, end } = await launch(t);
  await run((_places, { select }) => select('terminal', 'L1'));
  assert.equal(dockTerminal(), 'terminal');
  await run(({ moveTo }) => moveTo('terminal', 'panel'));
  assert.deepEqual(layout().panel, ['terminal']);
  assert.equal(dockTerminal(), null);
  await act(async () => setSessionPanelShown(false));
  await run((_places, { select }) => select('terminal', 'L1'));
  assert.equal(getSessionPanelShown(), true);
  assert.equal(dockTerminal(), null);
  for (const room of ['covered', 'none']) {
    app.room = room;
    await run((_places, { surfaces }) => surfaces.setSessionSideSurface('s1', null));
    await run((_places, { select }) => select('terminal', 'L1'));
    assert.equal(dockTerminal(), 'terminal', `the panel is ${room}: the terminal opens in the dock`);
  }
  await end();
});

test("a child session shows its terminal in its owner's panel", async (t) => {
  const { run, app, dockTerminal, end } = await launch(t);
  await run(({ moveTo }) => moveTo('terminal', 'panel'));
  await run(({ showTerminalInSidePanel }) => showTerminalInSidePanel('L1', 's1', 'child'));
  assert.equal(app.surfaces.sessionSurfaceSources.get('s1')?.sessionId, 'child');
  assert.equal(dockTerminal(), null);
  await end();
});

test('a left view moved right leaves the left on what stood with it, and is taken out to its own place', async (t) => {
  const { run, layout, left, end } = await launch(t);
  await run(({ moveTo }) => moveTo('usage', 'left'));
  assert.deepEqual(layout().left[0], ['sessions', 'usage']);
  assert.equal(left(), 'usage');
  await run(({ moveTo }) => moveTo('usage', 'panel'));
  assert.deepEqual(layout().panel, ['usage']);
  assert.equal(left(), 'sessions');
  await run(({ takeOut }) => takeOut('usage'));
  assert.equal(sideViewHost(layout(), 'usage'), null);
  await end();
});

test('a view attached in a panel with no room opens on the left, and goes back once another view is picked', async (t) => {
  const { app, run, layout, left, end } = await launch(t);
  await run(({ moveTo }) => moveTo('search', 'panel'));
  app.room = 'none';
  await run((_places, { select }) => select('search'));
  assert.equal(left(), 'search');
  assert.equal(app.sidebarOpen, true);
  assert.equal(layout().panel, undefined);
  await run((_places, { select }) => select('agents'));
  assert.deepEqual(layout().panel, ['search']);
  await end();
});

test('a covered panel is uncovered for a window-wide view', async (t) => {
  const { app, run, dockTerminal, end } = await launch(t);
  await run(({ moveTo }) => moveTo('search', 'panel'));
  await run((_places, { select }) => select('terminal', 'L1'));
  app.room = 'covered';
  await run((_places, { select }) => select('search'));
  assert.equal(dockTerminal(), null);
  assert.equal(app.sidebarOpen, false);
  await end();
});

test('a folder link reveals in the attached Files tree, in the dock where the panel cannot show', async (t) => {
  const { app, run, end } = await launch(t);
  await run(({ openFolder }) => openFolder('L1', 'C:/p', 'src'));
  assert.equal(app.docks.paneSideDocks.entryFor('L1').surface, 'files');
  await run(({ moveTo }) => moveTo('files', 'panel'));
  const { surface, open, folder } = app.docks.paneSideDocks.entryFor('L1');
  assert.deepEqual({ surface, open, folder }, { surface: '', open: false, folder: undefined });
  await run(({ openFolder }) => openFolder('L1', 'C:/p', 'src'));
  assert.equal(app.docks.sideViewPlaces.revealedFolder('L1', 's1').rel, 'src');
  assert.equal(app.docks.sideViewPlaces.revealedFolder('L1', 'other'), null);
  assert.equal(app.docks.paneSideDocks.entryFor('L1').open, false);
  app.room = 'covered';
  await run(({ openFolder }) => openFolder('L1', 'C:/p', 'src'));
  assert.equal(app.docks.paneSideDocks.entryFor('L1').surface, 'files');
  await end();
});

test('a view let go in a pane stands beside the one it was let go on, and nowhere in a panel with no room', async (t) => {
  const { app, run, layout, left, end } = await launch(t);
  const spot = (host, target, placement) => ({ host, leafId: host === 'panel' ? 'L1' : '', target, placement });
  const { canPlace } = app.docks.sideViewPlaces;
  await run(({ place }) => place('search', spot('panel', null, 'after')));
  await run(({ place }) => place('terminal', spot('panel', 'search', 'before')));
  assert.deepEqual(layout().panel, ['terminal', 'search']);
  assert.equal(canPlace('agents', spot('panel', 'search', 'after')), false, 'two views stand there already');
  assert.equal(canPlace('terminal', spot('panel', 'search', 'before')), false, 'it stands there');
  assert.equal(canPlace('terminal', spot('panel', 'search', 'after')), true);
  app.room = 'none';
  assert.equal(canPlace('terminal', spot('panel', 'search', 'after')), false);
  await run(({ place }) => place('search', spot('left', 'sessions', 'before')));
  assert.deepEqual(layout().left[0], ['search', 'sessions']);
  assert.equal(left(), 'search');
  await end();
});
