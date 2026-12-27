// Issue #289: Back/Forward walks sessions and editor locations in visit order,
// with session visits recorded at the single activation point.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { createNavigationHistory, sessionStillExists } from './navigation-history.ts';
import { useEditorNavigation } from './use-editor-navigation.ts';
import { useAppSessionOpen } from './app-shell-session-open.ts';
import { useAppTaskLifecycle } from './app-root/use-app-task-lifecycle.ts';
import { seedCreatedSessionLane } from './session-lane-store.ts';
import { useAppTabActions } from './app-root/use-app-tab-actions.ts';
import { setSessionTabMode } from './session-tab-mode.ts';

const session = (id) => ({ kind: 'session', id });

/** The real activation, open, agent-link and Back/Forward hooks over one pane. */
async function mountNavigation(t, sessions) {
  const { root } = installTestDom(t, {
    rootId: 'root',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent', 'localStorage'],
  });
  setSessionTabMode('multiple');
  for (const row of sessions) seedCreatedSessionLane(row.id, { sessionId: row.id });
  const leaf = { id: 'leaf-1', tabs: [], activeKey: '' };
  const paneWorkspace = {
    leaves: [leaf],
    focusedLeafId: 'leaf-1',
    focusedLeaf: leaf,
    focusLeaf() {},
    openInFocused(selection) {
      if (!leaf.tabs.some((tab) => tab.kind === selection.kind && tab.id === selection.id)) leaf.tabs.push(selection);
    },
    promoteInLeaf() {},
    splitFocused() {},
  };
  const navigationHistory = { current: createNavigationHistory() };
  const view = { history: navigationHistory.current, leaf, sessions, opens: [] };
  const noop = () => {};
  function Harness() {
    const [selection, setSelection] = React.useState({ kind: 'new' });
    const selectionRef = React.useRef(selection);
    selectionRef.current = selection;
    const navigationEpoch = React.useRef(0);
    const lifecycle = useAppTaskLifecycle({
      selection,
      setSelection,
      selectionRef,
      paneWorkspace,
      paneLeavesRef: { current: paneWorkspace.leaves },
      focusedLeafIdRef: { current: 'leaf-1' },
      viewedSessionRef: { current: '' },
      unreadViewedSessionRef: { current: '' },
      navigationHistory,
      pendingConversationHandoff: { current: null },
      setConversationHandoff: noop,
      navigationEpoch,
      setRequestedSessionId: noop,
      setComposerFocusRequest: noop,
      closeSidebarForNavigation: noop,
      newTaskDeferred: false,
      lastNewTaskPrefs: { current: null },
      effectiveDraftProjectPath: (path) => path,
      preferredDraftProjectPath: '',
      resetNewTaskDraft: noop,
      draftPanePrefs: { current: new Map() },
      inheritedDraftPrefs: () => ({ projectPath: '', modelSelection: null, workflow: null, orchestrationMode: 'none' }),
      persistDraftPanePrefs: noop,
      setDraftPrefsVersion: noop,
      openSessionRef: { current: async () => {} },
      openProjects: noop,
      refreshProjects: async () => {},
      stageNewTaskProject: noop,
      sessions: view.sessions,
      refreshSessions: async () => [],
      applySnapshot: noop,
      projects: [],
      clearNewTaskPreferences: noop,
      setCommandSurface: noop,
      setCommandSurfaceSessionId: noop,
    });
    const { openSession } = useAppSessionOpen({
      navigationEpoch,
      closeSidebarForNavigation: noop,
      setRequestedSessionId: noop,
      sessions: view.sessions,
      tabs: lifecycle.tabs,
      finishPendingConversationHandoff: lifecycle.finishPendingConversationHandoff,
      activateSelection: lifecycle.activateSelection,
    });
    const tabActions = useAppTabActions({
      paneWorkspace,
      setTabs: lifecycle.setTabs,
      closeSidebarPanels: noop,
      setSessionSideSurface: noop,
      paneSideDocks: { select: noop, temporarySelect: noop },
      sessionPaneSurfaces: {
        agentSessionPanels: new Map(),
        browserSurfaces: new Map(),
        pendingBrowserAutoReveal: { current: new Set() },
        browserAutoRevealSuppressed: { current: new Set() },
        pendingDockReveals: { current: new Map() },
        dockRevealTick: 0,
        queueDockReveal() {},
        showSessionSurface() {},
      },
      openFileTab: noop,
      openSession,
      activeProjectPath: '',
    });
    const navigation = useEditorNavigation({
      setTabs: lifecycle.setTabs,
      openSelectionInFocusedPane: paneWorkspace.openInFocused,
      navigationHistory,
      openSession: (id) => {
        view.opens.push(id);
        return view.failOpens ? Promise.reject(new Error(`${id} failed to open`)) : openSession(id);
      },
      sessionAvailable: (id) => sessionStillExists(id, view.sessions, paneWorkspace.leaves),
      sessionOnScreen: (id) => !view.studioInFront && view.shown() === id,
    });
    Object.assign(view, {
      selection,
      openSession,
      openAgentSession: tabActions.dockOpenAgentSession,
      back: () => navigation.navigateEditorHistory(-1),
      forward: () => navigation.navigateEditorHistory(1),
    });
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  view.run = (action) => act(async () => action());
  view.shown = () => (view.selection.kind === 'session' ? view.selection.id : view.selection.kind);
  return view;
}

test('sessions opened A, B, C walk Back to B and A and Forward to B without recording, and a new visit truncates', async (t) => {
  const view = await mountNavigation(t, [{ id: 'A' }, { id: 'B' }, { id: 'C' }, { id: 'D' }]);
  for (const id of ['A', 'B', 'C']) await view.run(() => view.openSession(id));
  assert.equal(view.shown(), 'C');
  await view.run(view.back);
  assert.equal(view.shown(), 'B');
  await view.run(view.back);
  assert.equal(view.shown(), 'A');
  await view.run(view.forward);
  assert.equal(view.shown(), 'B');
  assert.deepEqual(view.history.entries, [session('A'), session('B'), session('C')]);
  await view.run(() => view.openSession('D'));
  assert.deepEqual(view.history.entries, [session('A'), session('B'), session('D')]);
  await view.run(view.forward);
  assert.equal(view.shown(), 'D');
});
