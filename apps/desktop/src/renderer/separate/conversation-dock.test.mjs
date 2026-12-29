// The terminal beside a conversation starts in that conversation's folder, in the main window as in a window of its own.
import assert from 'node:assert/strict';
import test, { mock } from 'node:test';
import React, { act, useEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';

const h = React.createElement;
const PROJECT = 'C:\\Project\\mixdog';
const noop = () => {};
const DESCRIPTORS = new Map(['terminal', 'files'].map((id) => [id, { id, label: id, icon: () => h('span') }]));

/** The folder of each shell the shown terminal asked for, in order. */
let asked = [];
mock.module('../TerminalPane.tsx', {
  defaultExport: function TerminalPane({ cwd }) {
    useEffect(() => void asked.push(cwd), [cwd]);
    return null;
  },
  namedExports: { terminalPaintsAtOnce: () => false, disposeTerminalPane: async () => {} },
});

/** The dock of session `id` in one window, with `given` of what the window has read so far. */
async function mountDock(t, inWindow, id, given) {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><div class="desktop-body"></div><main id="root"></main></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'MutationObserver', 'Event', 'CustomEvent'],
  });
  dom.window.HTMLElement.prototype.getBoundingClientRect = () => ({
    ...{ x: 0, y: 0, left: 0, top: 0, right: 400, bottom: 300, width: 400, height: 300 },
  });
  window.localStorage.clear();
  asked = [];
  const leaf = { type: 'leaf', id: 'L1', tabs: [{ kind: 'session', id }], activeKey: `session:${id}` };
  const { default: ConversationDock } = await import('./conversation-dock.tsx');
  const { useAppWorkbenchViews } = await import('../app-root/use-app-workbench-views.tsx');
  const { useAppSideDocks } = await import('../use-app-side-docks.ts');
  const { useSessionPaneSurfaces } = await import('../use-session-pane-surfaces.ts');
  const { useSideViewSelection } = await import('../app-shell-side-views.ts');
  const { SessionTerminalParkingHost } = await import('../session-terminal-surfaces.tsx');
  const { releaseSessionTerminalTabs } = await import('../session-terminal-tabs.ts');
  const { terminalPaneModule } = await import('../lazy-widgets.ts');
  const { sessionProjectPath } = await import('../../shared/project-identity.ts');
  const paneWorkspace = { leaves: [leaf], focusedLeafId: leaf.id, focusLeaf: noop, promoteInLeaf: noop };
  let controls;
  let give;

  function OwnWindow({ sessions, ready, projects }) {
    return h(ConversationDock, {
      ...{ leaf, owner: id, handover: {}, descriptors: DESCRIPTORS, sessions, sessionsReady: ready, onShown: noop },
      offered: new Set(['terminal', 'files']),
      registeredProjectPath: (path) => projects.find((project) => project.path === path)?.path ?? '',
      projectPath: sessionProjectPath(
        sessions.find((session) => session.id === id),
        projects
      ),
      onControls: (given) => (controls = given),
    });
  }

  function MainWindow({ sessions, ready, projects }) {
    const surfaces = useSessionPaneSurfaces();
    const docks = useAppSideDocks({ paneWorkspace, sessionSurfaces: surfaces, applySidebarOpen: noop });
    const select = useSideViewSelection({
      ...{ sideOf: docks.workbenchSideLayout.sideOf, groupFor: docks.workbenchSideLayout.groupFor },
      ...{ showInSidePanel: docks.sideViewPlaces.showInSidePanel, showAtHome: docks.workbenchSideLayout.showAtHome },
      ...{ selectDock: docks.paneSideDocks.select, activeSideViews: docks.activeSideViews },
      ...{ setActiveSideViews: docks.setActiveSideViews, sidebarOpen: false, applySidebarOpen: noop },
      ...{ closeSidebarPanels: noop, mountSidebarPanel: noop, trackSidebarPanelModule: noop },
      ...{ refreshProjects: async () => {}, paneLeavesRef: { current: [leaf] }, focusedLeafIdRef: { current: 'L1' } },
      ...{ paneLeaves: [leaf], focusedLeafId: leaf.id, browserSurfaces: surfaces.browserSurfaces },
      pendingBrowserAutoReveal: surfaces.pendingBrowserAutoReveal,
      setSessionSideSurface: surfaces.setSessionSideSurface,
      setSessionPanelView: surfaces.setSessionPanelView,
    });
    controls = { select: (view) => select(view, leaf.id) };
    const views = useAppWorkbenchViews({
      ...{ sessions, sessionCatalogReady: ready, projects, paneWorkspace, sessionPaneSurfaces: surfaces },
      ...{ paneSideDocks: docks.paneSideDocks, workbenchSideLayout: docks.workbenchSideLayout },
      ...{ sideViewPlaces: docks.sideViewPlaces, sideViewDescriptors: DESCRIPTORS, desktopBootReady: false },
      ...{ closePaneRightRegion: docks.closePaneRightRegion, selectWorkbenchSideView: select, sideFileGuard: {} },
      ...{ workingSessionIds: new Set(), unreadSessionIds: new Set(), sidebarSelection: { kind: 'session', id } },
      registeredProjectPath: (path) => projects.find((project) => project.path === path)?.path ?? '',
      // The project last worked in, which is another one.
      quickAccessProjectPath: 'C:\\Project\\other',
      resolvedDraftPrefsFor: () => ({ projectPath: '' }),
    });
    return h(
      React.Fragment,
      null,
      views.renderPaneSideDock(leaf, true),
      h(SessionTerminalParkingHost, { controller: surfaces.terminalSurfaces })
    );
  }

  function Window() {
    const [now, setNow] = useState(given);
    give = setNow;
    return h(inWindow === 'own' ? OwnWindow : MainWindow, now);
  }
  const root = createRoot(document.getElementById('root'));
  const settle = async () => {
    await terminalPaneModule.load();
    await new Promise((resolve) => setTimeout(resolve, 0));
  };
  await act(async () => root.render(h(Window)));
  await act(async () => {
    controls.select('terminal');
    await settle();
  });
  t.after(async () => {
    await act(async () => {
      root.unmount();
      await settle();
    });
    releaseSessionTerminalTabs(id);
    restore();
  });
  return {
    give: (next) =>
      act(async () => {
        give((now) => ({ ...now, ...next }));
        await settle();
      }),
  };
}

const projects = [{ path: PROJECT, name: 'mixdog', alias: null }];
const row = (id, more) => ({ id, title: id, classification: 'task', projectPath: null, cwd: PROJECT, ...more });

for (const inWindow of ['main', 'own']) {
  test(`${inWindow} window: the terminal of a session an agent made, which names no project, starts in its folder`, async (t) => {
    const id = `${inWindow}-agent-made`;
    await mountDock(t, inWindow, id, { sessions: [row(id)], ready: true, projects });
    assert.deepEqual(asked, [PROJECT]);
  });

  test(`${inWindow} window: a worktree goes before the project`, async (t) => {
    const id = `${inWindow}-worktree`;
    const workspace = { cwd: 'C:\\wt\\a', projectPath: PROJECT };
    const sessions = [row(id, { projectPath: PROJECT, workspace })];
    await mountDock(t, inWindow, id, { sessions, ready: true, projects });
    assert.deepEqual(asked, ['C:\\wt\\a']);
  });

  test(`${inWindow} window: a terminal opened before the session list and the projects came waits for the list alone`, async (t) => {
    const id = `${inWindow}-early`;
    const dock = await mountDock(t, inWindow, id, { sessions: [], ready: false, projects: [] });
    assert.deepEqual(asked, [], 'no shell in a folder nobody named');
    await dock.give({ sessions: [row(id, { projectPath: PROJECT })], ready: true });
    assert.deepEqual(asked, [PROJECT]);
    await dock.give({ projects });
    assert.deepEqual(asked, [PROJECT]);
  });
}
