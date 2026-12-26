// The window's side docks with the real layout and selection, a pane that answers for its panel's room.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { renderPaneDockStripTrailing } from './app-shell-side-dock.tsx';
import { useSideViewSelection } from './app-shell-side-views.ts';
import { installFocusModality } from './focus-modality.ts';
import { registerSessionRailRoom } from './session-rail-layout.ts';
import { getSessionPanelShown, setSessionPanelShown, setSidePanelPosition } from './side-panel-preferences.ts';
import { sideViewHost } from './side-view-groups.ts';
import { SideViewArrangementProvider, SideViewHeader, SideViewScope, SideViewTitle } from './side-view-title.tsx';
import { installTestDom } from './test-support/test-dom.mjs';
import { navigationKey } from './text-format.ts';
import { useAppSideDocks } from './use-app-side-docks.ts';
import { useSessionPaneSurfaces } from './use-session-pane-surfaces.ts';
import { WorkspaceTabStrip } from './WorkspaceTabStrip.tsx';
import { applyVisualizeEvent, onVisualizeRevealRequested, visualizeUpdatedTabs } from './visualize-store.ts';

/** `behind`: sessions in the pane's other tabs. `titles`: draws each view's title row. `view`: the pane's one tab instead. */
async function launch(t, { session = 's1', behind = [], titles = false, view = null } = {}) {
  const tabs = view ? [view] : [session, ...behind].map((id) => ({ kind: 'session', id }));
  const leaves = [{ type: 'leaf', id: 'L1', tabs, activeKey: view ? navigationKey(view) : `session:${session}` }];
  const { root } = installTestDom(t, {
    rootId: 'root',
    jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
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
      paneWorkspace: { leaves, focusedLeafId: 'L1' },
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
      paneLeavesRef: { current: leaves },
      focusedLeafIdRef: { current: 'L1' },
      paneLeaves: leaves,
      focusedLeafId: 'L1',
      browserSurfaces: surfaces.browserSurfaces,
      pendingBrowserAutoReveal: surfaces.pendingBrowserAutoReveal,
      setSessionSideSurface: surfaces.setSessionSideSurface,
      setSessionPanelView: surfaces.setSessionPanelView,
      dockOpenGate: { module: { peek: () => true, load: async () => {} }, waits: () => false },
      searchOpenGate: { module: { peek: () => true, load: async () => {} }, waits: () => false },
    });
    Object.assign(app, { docks, surfaces, select });
    if (!titles) return null;
    const { layout } = docks.workbenchSideLayout;
    const { takeOut, resetPlaces, moveTo, canMoveTo } = docks.sideViewPlaces;
    const left = layout.left.find((group) => group.includes(docks.activeSideViews.left)) ?? [];
    const title = (id) =>
      React.createElement(
        'div',
        { key: id, className: 'workbench-side-section' },
        React.createElement(
          SideViewScope,
          { id, active: true },
          React.createElement(SideViewHeader, null, React.createElement(SideViewTitle, null, id))
        )
      );
    const host = (name, ids) => React.createElement('div', { key: name, 'data-host': name }, ids.map(title));
    return React.createElement(
      SideViewArrangementProvider,
      { value: { layout, descriptors: new Map(), canMoveTo, moveTo, takeOut, reset: resetPlaces } },
      host('left', app.sidebarOpen ? left : []),
      host('panel', layout.panel ?? []),
      React.createElement(
        'div',
        { 'data-pane-id': 'L1' },
        view
          ? [
              React.createElement(WorkspaceTabStrip, {
                key: 'strip',
                tabs: [{ key: navigationKey(view), title: 'CHANGELOG.md', selection: view }],
                activeKey: navigationKey(view),
                focused: true,
                paneId: 'L1',
                single: view.single,
                onSelectTab() {},
                onCloseTab() {},
                onReorderTab() {},
                onNewTask() {},
              }),
              // The app's own rule: the button goes with the last attached view.
              renderPaneDockStripTrailing(leaves[0], {
                workbenchSideLayout: docks.workbenchSideLayout,
                paneSideDocks: docks.paneSideDocks,
                sessionSurfaces: surfaces,
                sideViewDescriptors: new Map(),
                focusedLeafId: 'L1',
              }),
            ]
          : React.createElement('button', {
              type: 'button',
              className: 'pane-dock-toggle',
              'data-view': 'session-panel',
            })
      )
    );
  }
  await act(async () => root.render(React.createElement(App)));
  return {
    app,
    run: (change) => act(async () => void change(app.docks.sideViewPlaces, app)),
    layout: () => app.docks.workbenchSideLayout.layout,
    left: () => app.docks.activeSideViews.left,
    dockTerminal: () => app.surfaces.sessionSideSurfaces.get(session) ?? null,
    /** The dock covers or shows something in the pane, for its session or another that comes to it. */
    dockOpen: (id = session) => app.docks.sessionDockOpen('L1', id),
  };
}

test('the terminal moved to the side panel leaves the docks, and opens there after that', async (t) => {
  const { app, run, layout, dockTerminal } = await launch(t);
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
});

test("a child session shows its terminal in its owner's panel", async (t) => {
  const { run, app, dockTerminal } = await launch(t);
  await run(({ moveTo }) => moveTo('terminal', 'panel'));
  await run(({ showTerminalInSidePanel }) => showTerminalInSidePanel('L1', 's1', 'child'));
  assert.equal(app.surfaces.sessionSurfaceSources.get('s1')?.sessionId, 'child');
  assert.equal(dockTerminal(), null);
});

for (const [session, view] of [
  ['s1', 'visualize'],
  ['s1', 'session-diff'],
  ['sess_home_lead', 'routines'],
])
  test(`the terminal moved out of a dock with ${view} under it is what shows: the dock folds whole`, async (t) => {
    const { app, run, dockOpen } = await launch(t, { session });
    await run((_places, { select }) => select(view, 'L1'));
    assert.equal(dockOpen(), true);
    await run((_places, { select }) => select('terminal', 'L1'));
    app.room = 'covered';
    await run(({ moveTo }) => moveTo('terminal', 'panel'));
    assert.equal(dockOpen(), false);
    assert.equal(getSessionPanelShown(), true);
  });

test("moved with a child's terminal in the dock, the panel goes on with that one", async (t) => {
  const { app, run, dockOpen } = await launch(t);
  await run((_places, { surfaces }) => surfaces.showSessionSurface('s1', 'child', 'terminal'));
  app.room = 'covered';
  await run(({ moveTo }) => moveTo('terminal', 'panel'));
  assert.equal(app.surfaces.sessionSurfaceSources.get('s1')?.sessionId, 'child');
  assert.equal(dockOpen(), false);
});

test('a session not on screen has its dock folded too, unless that showed another view than the moved terminal', async (t) => {
  const { run, dockOpen } = await launch(t);
  await run((_places, { surfaces }) => {
    for (const [id, view, options] of [
      ['under', 'session-diff'],
      ['front', 'visualize', { front: true }],
    ]) {
      surfaces.setSessionSideSurface(id, 'terminal');
      surfaces.setSessionPanelView(id, view, options);
    }
  });
  await run(({ moveTo }) => moveTo('terminal', 'panel'));
  assert.deepEqual([dockOpen('under'), dockOpen('front')], [false, true]);
});

test('Files moved out of a dock with the terminal under it is what shows', async (t) => {
  const { app, run, dockOpen } = await launch(t);
  await run((_places, { select }) => select('terminal', 'L1'));
  await run(({ openFolder }) => openFolder('L1', 'C:/p', 'src'));
  app.room = 'covered';
  await run(({ moveTo }) => moveTo('files', 'panel'));
  assert.equal(dockOpen(), false);
});

test('a folder opens in the dock beside no conversation, also where Files stand in the panel of one', async (t) => {
  const { app, run, dockOpen } = await launch(t, { session: '', view: { kind: 'file', path: 'CHANGELOG.md' } });
  await run(({ moveTo }) => moveTo('files', 'panel'));
  assert.equal(dockOpen(''), false);
  await run(({ openFolder }) => openFolder('L1', 'C:/p', ''));
  assert.deepEqual([dockOpen(''), app.docks.paneSideDocks.entryFor('L1').surface], [true, 'files']);
});

test('a left view moved right leaves the left on what stood with it, and is taken out to its own place', async (t) => {
  const { run, layout, left } = await launch(t);
  await run(({ moveTo }) => moveTo('usage', 'left'));
  assert.deepEqual(layout().left[0], ['sessions', 'usage']);
  assert.equal(left(), 'usage');
  await run(({ moveTo }) => moveTo('usage', 'panel'));
  assert.deepEqual(layout().panel, ['usage']);
  assert.equal(left(), 'sessions');
  await run(({ takeOut }) => takeOut('usage'));
  assert.equal(sideViewHost(layout(), 'usage'), null);
});

test('a view attached in a panel with no room opens on the left, and goes back once another view is picked', async (t) => {
  const { app, run, layout, left } = await launch(t);
  await run(({ moveTo }) => moveTo('search', 'panel'));
  app.room = 'none';
  await run((_places, { select }) => select('search'));
  assert.equal(left(), 'search');
  assert.equal(app.sidebarOpen, true);
  assert.equal(layout().panel, undefined);
  await run((_places, { select }) => select('agents'));
  assert.deepEqual(layout().panel, ['search']);
});

test('a covered panel is uncovered for a window-wide view', async (t) => {
  const { app, run, dockTerminal } = await launch(t);
  await run(({ moveTo }) => moveTo('search', 'panel'));
  await run((_places, { select }) => select('terminal', 'L1'));
  app.room = 'covered';
  await run((_places, { select }) => select('search'));
  assert.equal(dockTerminal(), null);
  assert.equal(app.sidebarOpen, false);
});

test('a view moved, taken out or put back from the keyboard leaves the focus on a side view, or on the panel button', async (t) => {
  const { app, run } = await launch(t, { titles: true });
  const uninstall = installFocusModality();
  const titleIn = (host, id) => document.querySelector(`[data-host="${host}"] [data-side-view-title="${id}"]`);
  const nameOf = (row) => row.querySelector('.side-view-name [role="button"]');
  const press = (element, key) =>
    act(async () => {
      element.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
      if (element.tagName === 'BUTTON') element.click();
    });
  /** Opens the title's menu with Enter and picks `label` there. */
  const pick = async (row, label) => {
    nameOf(row).focus();
    await press(nameOf(row), 'Enter');
    const item = [...document.querySelectorAll('[role="menuitem"]')].find((entry) => entry.textContent === label);
    assert.ok(item, label);
    await press(item, 'Enter');
  };
  const focused = () => document.activeElement;
  await act(async () => setSessionPanelShown(true));
  await run(({ showSideView }) => showSideView('sessions'));
  await run(({ place }) => place('search', { host: 'panel', leafId: 'L1', target: null, placement: 'after' }));
  await run(({ place }) => place('usage', { host: 'left', leafId: '', target: 'sessions', placement: 'after' }));
  assert.equal(app.sidebarOpen, true);

  await pick(titleIn('left', 'usage'), 'Move to the right');
  assert.equal(focused(), nameOf(titleIn('panel', 'usage')), 'moved: the view itself');
  await pick(titleIn('panel', 'usage'), 'Take out');
  assert.equal(focused(), nameOf(titleIn('panel', 'search')), 'the view that stays beside it');
  await pick(titleIn('panel', 'search'), 'Take out');
  assert.equal(focused(), document.querySelector('.pane-dock-toggle'), 'the last one: the panel button');

  await run(({ place }) => place('usage', { host: 'left', leafId: '', target: 'sessions', placement: 'after' }));
  await pick(titleIn('left', 'usage'), 'Back to the first arrangement');
  assert.equal(titleIn('left', 'usage'), null);
  assert.equal(focused(), nameOf(titleIn('left', 'sessions')));
  // The pointer leaves the focus where it is.
  await run(({ place }) => place('usage', { host: 'left', leafId: '', target: 'sessions', placement: 'after' }));
  document.activeElement.blur();
  document.dispatchEvent(new window.Event('pointerdown'));
  await run(({ takeOut }) => takeOut('usage'));
  assert.equal(focused(), document.body);
  uninstall();
});

for (const single of [true, false])
  test(`the last panel view of a ${single ? 'single' : 'strip'} file tab leaves the focus on the tab's title as its button goes too`, async (t) => {
    const view = { kind: 'file', project: 'p', rel: 'CHANGELOG.md', single };
    const { run } = await launch(t, { titles: true, view });
    const uninstall = installFocusModality();
    const button = () => document.querySelector('.pane-dock-toggle[data-view="session-panel"]');
    await act(async () => setSessionPanelShown(true));
    for (const leave of [({ takeOut }) => takeOut('usage'), ({ resetPlaces }) => resetPlaces()]) {
      await run(({ place }) => place('usage', { host: 'panel', leafId: 'L1', target: null, placement: 'after' }));
      assert.ok(button());
      const name = document.querySelector('[data-side-view-title="usage"] .side-view-name [role="button"]');
      name.focus();
      await act(async () =>
        name.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }))
      );
      await run(leave);
      assert.equal(button(), null);
      assert.ok(document.activeElement.matches('.workspace-tab-compact-current, .workspace-tab-main'));
    }
    uninstall();
  });

test('a folder link reveals in the attached Files tree, in the dock where the panel cannot show', async (t) => {
  const { app, run } = await launch(t);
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
});

test('a view let go in a pane stands beside the one it was let go on, and nowhere in a panel with no room', async (t) => {
  const { app, run, layout, left } = await launch(t);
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
});

for (const view of ['terminal', 'files', 'usage'])
  test(`a visual the user did not ask for never covers ${view} attached to the side panel`, async (t) => {
    const { app, run } = await launch(t, { behind: ['behind'] });
    const reveals = [];
    t.after(onVisualizeRevealRequested((id) => reveals.push(id)));
    const turnEnd = async (sessionId) => {
      const tabs = [{ id: 'v1', label: 'a', kind: 'html', panes: [{ target: 'a.html' }], versions: [{ n: 1 }] }];
      const state = { sessionId, tabs, active: 'v1' };
      await act(async () => applyVisualizeEvent({ sessionId, state, reveal: true, tab: 'v1' }));
      return reveals.splice(0);
    };
    const sessions = ['s1', 'behind', 'no-tab'];
    for (const id of sessions) assert.deepEqual(await turnEnd(id), [id], `${id}: nothing attached`);
    await run(({ moveTo }) => moveTo(view, 'panel'));
    for (const id of sessions) {
      assert.deepEqual(await turnEnd(id), [], `${id}: the attached view stays`);
      assert.deepEqual([...visualizeUpdatedTabs(id)], ['v1'], `${id}: the tab is marked`);
    }
    app.room = 'none';
    for (const id of sessions) assert.deepEqual(await turnEnd(id), [id], `${id}: the pane has no room for the panel`);
    app.room = 'free';
    await act(async () => setSessionPanelShown(false));
    for (const id of sessions) assert.deepEqual(await turnEnd(id), [id], `${id}: the panel is not shown`);
    await act(async () => setSessionPanelShown(true));
    await act(async () => setSidePanelPosition('bottom'));
    for (const id of sessions) assert.deepEqual(await turnEnd(id), [id], `${id}: a dock below covers nothing`);
    await act(async () => setSidePanelPosition('right'));
  });
