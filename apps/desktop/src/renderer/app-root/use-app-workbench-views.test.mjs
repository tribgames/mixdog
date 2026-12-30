import { renderCount, resetRenderCount } from '../test-support/react-render-count.mjs';
import test from 'node:test';
import { waitFor } from '../test-support/wait-for.mjs';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { defaultSessionLaneStore } from '../session-lane-store.ts';
import { installTestDom } from '../test-support/test-dom.mjs';
import { useAppWorkbenchViews } from './use-app-workbench-views.tsx';

/** Mounts the hook with stub options; `overrides` replace stubs, `userAgent` picks the surface. */
async function mountViews(overrides = {}, userAgent) {
  const { dom, restore } = installTestDom(null, {
    jsdom: { url: 'about:blank' },
    expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent'],
  });
  if (userAgent) {
    Object.defineProperty(dom.window.navigator, 'userAgent', { configurable: true, value: userAgent });
    Object.defineProperty(dom.window.navigator, 'maxTouchPoints', { configurable: true, value: 5 });
  }

  let hookResult = null;

  function TestHarness() {
    hookResult = useAppWorkbenchViews({
      sessions: [{ id: 's1', projectPath: '/projects/repo1' }],
      sessionCatalogReady: true,
      workingSessionIds: new Set(),
      unreadSessionIds: new Set(),
      sidebarSelection: { kind: 'session', id: 's1' },
      sidebarNewTask: () => {},
      sidebarNewStudio: () => {},
      prefetchSession: async () => true,
      sidebarResumeSession: () => {},
      renameSession: async () => {},
      archiveSession: async () => {},
      deleteSession: async () => {},
      sideViewDescriptors: new Map(),
      renderSidebarPanel: () => null,
      mountedSidebarPanels: new Set(),
      sessionDiffs: new Map(),
      setSessionDiff: () => {},
      snapshotStore: { get: () => ({}) },
      quickAccessProjectPath: '/projects/default',
      workbenchWorkspace: { workspace: { folders: [] } },
      selectToolProject: () => {},
      dockOpenFile: () => {},
      dockOpenFileAt: () => {},
      dockOpenDiff: () => {},
      dockOpenPullRequest: () => {},
      dockOpenLeadSession: () => {},
      dockOpenAgentSession: () => {},
      paneSideDocks: {
        open: () => {},
        select: () => {},
        temporarySelect: () => {},
        openDiff: () => {},
        get: () => undefined,
        setOpen: () => {},
        setDockState: () => {},
      },
      setSidebarDiff: () => {},
      registeredProjectPath: (path) => path,
      resolvedDraftPrefsFor: (draftKey) => ({
        projectPath: draftKey === 'd1' ? '/projects/draft1' : '',
        modelSelection: null,
        workflow: null,
        orchestrationMode: 'none',
      }),
      paneWorkspace: {
        leaves: [{ id: 'leaf-1', tabs: [{ kind: 'session', id: 's1' }], activeTabKey: 'session:s1' }],
        focusedLeafId: 'leaf-1',
        focusedLeaf: { id: 'leaf-1', tabs: [{ kind: 'session', id: 's1' }], activeTabKey: 'session:s1' },
        layout: { kind: 'leaf', id: 'leaf-1' },
        focusLeaf: () => {},
        activateTab: () => {},
      },
      sessionPaneSurfaces: {
        browserSurfaces: new Map(),
        terminalSurfaces: new Map(),
        sessionDiffs: new Map(),
        sessionPanelViews: new Map(),
        sessionSideSurfaces: new Map(),
      },
      workbenchSideLayout: {
        layout: { left: [], right: [] },
        sideOf: () => 'left',
      },
      closePaneRightRegion: () => {},
      selectWorkbenchSideView: () => {},
      openFileTab: () => {},
      desktopBootReady: true,
      bottomPanel: {
        open: false,
        tab: 'problems',
        setOpen: () => {},
        setTab: () => {},
      },
      problemsFilter: '',
      setProblemsFilter: () => {},
      problemsCollapseNonce: 0,
      setProblemsCollapseNonce: () => {},
      openProblemQuickFix: () => {},
      ...overrides,
    });
    return null;
  }

  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => {
    root.render(React.createElement(TestHarness));
  });
  assert.notEqual(hookResult, null);
  return {
    views: hookResult,
    async unmount() {
      await act(async () => {
        root.unmount();
      });
      restore?.();
    },
  };
}

test('the Changes view of a session with its own folder renders for that folder, not for a reply streaming in its lane', async (t) => {
  const mounted = await mountViews({
    sessions: [{ id: 'own', projectPath: '' }],
    registeredProjectPath: () => '',
    paneSideDocks: { entryFor: () => ({}) },
  });
  const root = createRoot(document.body.appendChild(document.createElement('div')));
  defaultSessionLaneStore.setShownSessionIds(['own']);
  t.after(async () => {
    defaultSessionLaneStore.setShownSessionIds([]);
    await act(async () => root.unmount());
    await mounted.unmount();
  });
  const items = [{ id: 'u1', kind: 'user', text: 'Go' }];
  const publish = (cwd, text) =>
    act(async () => {
      defaultSessionLaneStore.apply({
        sessionId: 'own',
        frameSource: 'live',
        snapshot: { sessionId: 'own', busy: true, items, cwd, streamingTail: { id: 'a1', kind: 'assistant', text } },
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
  await publish('C:/work/one', 'Hello');
  const view = mounted.views.renderWorkbenchSideView('right', 'session-diff', false, {
    sessionId: 'own',
    leafId: 'leaf-1',
    projectPath: '',
  });
  resetRenderCount();
  await act(async () => root.render(view));
  await waitFor(() => document.querySelector('[class*="session-diff"]'));
  resetRenderCount();
  await publish('C:/work/one', 'Hello world');
  assert.equal(renderCount().names.SessionDiffPane, undefined, 'a streamed word');
  await publish('C:/work/two', 'Hello world');
  await waitFor(() => renderCount().names.SessionDiffPane > 0);
  assert.ok(renderCount().names.SessionDiffPane > 0, 'the session moved to another folder');
});
