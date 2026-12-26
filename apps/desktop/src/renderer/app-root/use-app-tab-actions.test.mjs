import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';
import { useAppTabActions } from './use-app-tab-actions.ts';
import { setSessionTabMode } from '../session-tab-mode.ts';
import { navigationKey } from '../text-format.ts';

async function mountBasicActions() {
  const { dom } = installTestDom(null, {
    jsdom: { url: 'about:blank' },
    expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent'],
  });

  const tabs = [];
  const setTabs = (update) => {
    const next = typeof update === 'function' ? update(tabs) : update;
    tabs.length = 0;
    tabs.push(...next);
  };

  const focusedSelections = [];
  const panels = [];
  let terminalSelected = false;

  const paneWorkspace = {
    leaves: [{ id: 'leaf-1', tabs: [{ kind: 'session', id: 's1' }], activeTabKey: 'session:s1' }],
    focusedLeafId: 'leaf-1',
    focusedLeaf: { id: 'leaf-1', tabs: [{ kind: 'session', id: 's1' }], activeTabKey: 'session:s1' },
    focusLeaf: (_id) => {},
    openInFocused: (sel) => {
      focusedSelections.push(sel);
    },
    splitFocused: () => {},
  };

  let hookResult = null;

  function TestHarness() {
    hookResult = useAppTabActions({
      paneWorkspace,
      setTabs,
      closeSidebarPanels: () => {},
      setSessionSideSurface: (_id, surface) => {
        if (surface === 'terminal') terminalSelected = true;
      },
      paneSideDocks: {
        select: () => {},
        temporarySelect: () => {},
      },
      sessionPaneSurfaces: {
        agentSessionPanels: new Map(),
        browserSurfaces: new Map(),
        pendingBrowserAutoReveal: { current: new Set() },
        browserAutoRevealSuppressed: { current: new Set() },
        pendingDockReveals: { current: new Map() },
        dockRevealTick: 0,
        queueDockReveal() {},
        showSessionSurface() {},
        showAgentSessionPanel: (...panel) => panels.push(panel),
      },
      openFileTab: () => {},
      openSession: async () => {},
      activeProjectPath: '/p',
    });
    return null;
  }

  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => {
    root.render(React.createElement(TestHarness));
  });

  assert.notEqual(hookResult, null);
  return {
    actions: hookResult,
    tabs,
    focusedSelections,
    panels,
    terminalSelected: () => terminalSelected,
    unmount: () =>
      act(async () => {
        root.unmount();
      }),
  };
}

test('openTerminalTab for a session leaf opens a new terminal tab even when tabs exist, selects dock, and focuses it', async () => {
  const { activeSessionTerminalId, getSessionTerminalTabs, releaseSessionTerminalTabs, sessionTerminalId } =
    await import('../session-terminal-tabs.ts');
  const { clearTerminalFocusRequest, consumeTerminalFocus } = await import('../terminal-command-request.ts');
  const mounted = await mountBasicActions();
  clearTerminalFocusRequest();
  try {
    const first = sessionTerminalId('s1');
    assert.deepEqual(
      getSessionTerminalTabs('s1').tabs.map((tab) => tab.id),
      [first]
    );
    mounted.actions.openTerminalTab('leaf-1');
    assert.equal(mounted.terminalSelected(), true);
    const ids = () => getSessionTerminalTabs('s1').tabs.map((tab) => tab.id);
    const second = ids().at(-1);
    assert.deepEqual(ids(), [first, second]);
    assert.match(second, /^session-terminal:s1:\d+$/);
    assert.equal(activeSessionTerminalId('s1'), second);
    assert.equal(consumeTerminalFocus(second), true, 'new terminal tab requests focus');

    // Calling Create New Terminal again opens another tab even when tabs already exist.
    mounted.actions.openTerminalTab('leaf-1');
    const third = ids().at(-1);
    assert.deepEqual(ids(), [first, second, third]);
    assert.equal(new Set(ids()).size, 3);
    assert.equal(activeSessionTerminalId('s1'), third);
    assert.equal(consumeTerminalFocus(third), true);
  } finally {
    clearTerminalFocusRequest();
    releaseSessionTerminalTabs('s1');
    await mounted.unmount();
  }
});

test('New Terminal over a phone’s stored view opens no terminal', async () => {
  const { getSessionTerminalTabs } = await import('../session-terminal-tabs.ts');
  const { clearRemoteConnectionState, markStoredViewShown, setRemoteConnectionState } = await import(
    '../remote-connection-state.ts'
  );
  const mounted = await mountBasicActions();
  setRemoteConnectionState('connecting');
  markStoredViewShown();
  try {
    const before = getSessionTerminalTabs('s1').tabs.length;
    mounted.actions.openTerminalTab('leaf-1');
    assert.equal(getSessionTerminalTabs('s1').tabs.length, before);
    assert.equal(mounted.terminalSelected(), false);
  } finally {
    clearRemoteConnectionState();
    await mounted.unmount();
  }
});

test('openTerminalTab works when the focused pane is a file or browser, opening and focusing a utility terminal tab', async (t) => {
  const { clearTerminalFocusRequest, consumeTerminalFocus } = await import('../terminal-command-request.ts');
  clearTerminalFocusRequest();
  t.after(clearTerminalFocusRequest);
  for (const [selection, expectedCwd] of [
    [{ kind: 'file', project: '/proj-file', rel: 'a.ts' }, '/proj-file'],
    [{ kind: 'browser', id: 'b1', url: 'https://example.test' }, '/p'],
  ]) {
    const { calls, actions } = await mountStudioEntry(t, [{ id: 'leaf-1', tabs: [selection], activeKey: undefined }]);
    actions().openTerminalTab('leaf-1');
    assert.equal(calls.opened.length, 1);
    assert.equal(calls.opened[0].kind, 'terminal');
    assert.equal(calls.opened[0].cwd, expectedCwd);
    assert.equal(consumeTerminalFocus(calls.opened[0].id), true, 'utility terminal tab requests focus');
  }
});

test('a sub-agent whose tab is out is brought forward in its window, not shown again beside its parent', async (t) => {
  const mounted = await mountBasicActions();
  const { resetOutParts, setOutPart } = await import('../separate/out-parts.ts');
  const focused = [];
  window.mixdogDesktop = { separate: { focus: (key) => focused.push(key) } };
  t.after(async () => {
    resetOutParts();
    await mounted.unmount();
  });
  setOutPart('conversation:child', { part: { kind: 'conversation', sessionId: 'child' } });
  mounted.actions.dockPeekAgentSession('child', 'Survey', 's1');
  assert.deepEqual(focused, ['conversation:child']);
  assert.deepEqual(mounted.panels, []);
});

test('openDiffTab adds a diff tab and opens it in the focused pane', async () => {
  const mounted = await mountBasicActions();
  mounted.actions.openDiffTab('/repo', '\\src\\index.ts', { source: 'working' });
  assert.equal(mounted.tabs.length, 1);
  assert.equal(mounted.tabs[0].selection.kind, 'diff');
  assert.equal(mounted.tabs[0].selection.rel, 'src/index.ts');
  assert.equal(mounted.focusedSelections.length, 1);
  assert.equal(mounted.focusedSelections[0].kind, 'diff');
  await mounted.unmount();
});

/** The real session surfaces and pane docks under useAppTabActions, over one
 *  pane whose tabs and shown tab the test sets. */
async function mountShell(t, { tabs, active, host = {} }) {
  const { dom } = installTestDom(null, {
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent', 'localStorage'],
  });
  window.mixdogDesktop = host;
  const { useSessionPaneSurfaces } = await import('../use-session-pane-surfaces.ts');
  const { usePaneSideDocks } = await import('../pane-side-dock-state.ts');
  const { sessionSideDockEntryForSession } = await import('../session-side-surface-policy.ts');
  const { agentPoolStore, startAgentPool } = await import('../agent-activity-model.ts');
  const { sectionStoreFor } = await import('../section-store.ts');
  // The pool is the core's `agentPool` section: start it, and wait for the section store's first snapshot.
  startAgentPool(agentPoolStore(host));
  await sectionStoreFor(host)?.ready();
  const shell = { surfaces: null, docks: null, activeId: active };
  const leaf = () => ({
    id: 'leaf-1',
    tabs: tabs.map((id) => ({ kind: 'session', id })),
    activeKey: `session:${shell.activeId}`,
  });
  function Harness() {
    shell.surfaces = useSessionPaneSurfaces();
    shell.docks = usePaneSideDocks({
      leafIds: ['leaf-1'],
      groups: [['session-diff'], ['visualize'], ['browser'], ['terminal']],
      sessionOf: () => shell.activeId,
    });
    const current = leaf();
    useAppTabActions({
      paneWorkspace: {
        leaves: [current],
        focusedLeafId: 'leaf-1',
        focusedLeaf: current,
        focusLeaf() {},
        openInFocused() {},
        splitFocused() {},
      },
      setTabs() {},
      closeSidebarPanels() {},
      setSessionSideSurface: shell.surfaces.setSessionSideSurface,
      paneSideDocks: shell.docks,
      closePaneRightRegion() {},
      sessionPaneSurfaces: { ...shell.surfaces, browserSurfaces: { ensure() {} } },
      openFileTab() {},
      openSession: async () => {},
      activeProjectPath: '/p',
      openQuickOpen() {},
    });
    return null;
  }
  const root = createRoot(dom.window.document.getElementById('root'));
  const render = () => act(async () => root.render(React.createElement(Harness)));
  await render();
  t.after(async () => {
    await act(async () => root.unmount());
  });
  const shown = (sessionId) =>
    sessionSideDockEntryForSession(
      shell.docks.entryFor('leaf-1'),
      sessionId,
      shell.surfaces.sessionSideSurfaces.get(sessionId) ?? null,
      null,
      shell.surfaces.sessionPanelViews.get(sessionId) ?? null,
      shell.surfaces.panelViewFronts.has(sessionId)
    );
  const show = async (sessionId) => {
    shell.activeId = sessionId;
    await render();
  };
  return { shell, shown, show };
}

test('a visualize open keeps the browser behind it and never writes the Routines tile preference', async (t) => {
  const { agentHomeSessionId } = await import(
    '../../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs'
  );
  const { readRoutinesTilePreference } = await import('../routines-tile.ts');
  const { revealVisualizeTab } = await import('../visualize-store.ts');
  const home = agentHomeSessionId('watcher');
  assert.ok(home);
  const { shell, shown } = await mountShell(t, { tabs: [home], active: home });
  await act(async () => shell.surfaces.setSessionSideSurface(home, 'browser'));
  assert.equal(shown(home).surface, 'browser');
  await act(async () => revealVisualizeTab(home, 'v1'));
  // The latest open is in front; the browser stays the session's surface.
  assert.equal(shell.surfaces.sessionSideSurfaces.get(home), 'browser');
  assert.equal(shown(home).surface, '');
  assert.equal(shown(home).view, 'visualize');
  assert.equal(readRoutinesTilePreference(), null, 'an agent open leaves the tile preference unset');
  // A later browser open takes the front back.
  await act(async () => shell.surfaces.setSessionSideSurface(home, 'browser'));
  assert.equal(shown(home).surface, 'browser');
  assert.equal(shell.surfaces.sessionPanelViews.get(home), 'visualize');
});

test('an agent terminal run adopts the tab quietly, leaves dock/surface/tab/composer untouched, and parks no reveal on session switch', async (t) => {
  const { activeSessionTerminalId, getSessionTerminalTabs, releaseSessionTerminalTabs, sessionTerminalId } =
    await import('../session-terminal-tabs.ts');
  const { clearTerminalFocusRequest, consumeTerminalFocus } = await import('../terminal-command-request.ts');
  let runListener = null;
  const { shell, shown, show } = await mountShell(t, {
    tabs: ['s1', 's2'],
    active: 's1',
    host: {
      onTerminalRunRequested: (listener) => {
        runListener = listener;
        return () => {
          if (runListener === listener) runListener = null;
        };
      },
    },
  });
  t.after(() => {
    clearTerminalFocusRequest();
    releaseSessionTerminalTabs('s1');
    releaseSessionTerminalTabs('s2');
  });
  assert.ok(runListener, 'shell subscribes to onTerminalRunRequested');

  // 1. Active session with closed dock: dock stays closed, tab adopted, selected tab & composer focus untouched.
  const composer = document.createElement('textarea');
  document.body.append(composer);
  t.after(() => composer.remove());
  composer.focus();
  assert.equal(document.activeElement, composer);

  const s1First = sessionTerminalId('s1');
  await act(async () =>
    runListener({
      sessionId: 's1',
      terminalId: `${s1First}:2`,
      tabs: [
        { id: s1First, tab: 1, shell: 'pwsh', cwd: '/p' },
        { id: `${s1First}:2`, tab: 2, shell: 'git-bash', cwd: '/p' },
      ],
    })
  );
  assert.equal(shown('s1').open, false, 'dock stays closed');
  assert.equal(shown('s1').surface, '', 'no terminal surface selected');
  assert.equal(activeSessionTerminalId('s1'), s1First, 'active terminal tab unchanged');
  assert.deepEqual(
    getSessionTerminalTabs('s1').tabs.map((tab) => [tab.id, tab.shell]),
    [
      // The tab this device already had keeps its shell: a changed one would respawn its process.
      [s1First, ''],
      [`${s1First}:2`, 'git-bash'],
    ]
  );
  assert.equal(consumeTerminalFocus(`${s1First}:2`), false, 'no terminal focus requested');
  assert.equal(document.activeElement, composer, 'composer stays focused');

  // 2. Background session with a file tab open: agent run parks no reveal that fires on return.
  await act(async () => shell.docks.openFile('leaf-1', '/p', 'a.ts'));
  assert.equal(shown('s1').surface, 'file');
  await show('s2');
  await act(async () =>
    runListener({
      sessionId: 's1',
      terminalId: `${s1First}:3`,
      tabs: [
        { id: s1First, tab: 1, shell: 'pwsh', cwd: '/p' },
        { id: `${s1First}:2`, tab: 2, shell: 'git-bash', cwd: '/p' },
        { id: `${s1First}:3`, tab: 3, shell: 'cmd', cwd: '/p' },
      ],
    })
  );
  assert.equal(shown('s2').open, false, 'another tab is not touched');
  await show('s1');
  assert.equal(shown('s1').surface, 'file', 'returning to s1 keeps its file tab, no parked terminal reveal');
  assert.equal(activeSessionTerminalId('s1'), s1First, 'selected terminal tab still unchanged');
  assert.equal(getSessionTerminalTabs('s1').tabs.length, 3, 'third tab was adopted');
  assert.equal(consumeTerminalFocus(`${s1First}:3`), false, 'still no terminal focus requested');
});

test('a sub-agent terminal run records its peek line quietly without opening the dock, and clicking it reveals and focuses', async (t) => {
  const { revealSessionTerminalTab, clearTerminalFocusRequest, consumeTerminalFocus } = await import(
    '../terminal-command-request.ts'
  );
  const { getSessionTerminalTabs, releaseSessionTerminalTabs, sessionTerminalId } = await import(
    '../session-terminal-tabs.ts'
  );
  const { sessionSurfaceSessionFor } = await import('../session-side-surface-policy.ts');
  const { useChildSurfacePeeks } = await import('../child-surface-peeks.tsx');
  const pool = [{ sessionId: 'sub-1', parentSessionId: 'lead', ownerSessionId: 'lead', title: '시장 조사', tag: 'w1' }];
  let runListener = null;
  const { shell, shown } = await mountShell(t, {
    tabs: ['lead'],
    active: 'lead',
    host: {
      listAgentPool: async () => pool,
      onTerminalRunRequested: (listener) => {
        runListener = listener;
        return () => {
          if (runListener === listener) runListener = null;
        };
      },
    },
  });
  t.after(() => {
    clearTerminalFocusRequest();
    releaseSessionTerminalTabs('sub-1');
  });
  let peeks = [];
  function Peeks() {
    peeks = useChildSurfacePeeks('lead');
    return null;
  }
  const peekHost = document.createElement('div');
  document.body.append(peekHost);
  const peekRoot = createRoot(peekHost);
  await act(async () => peekRoot.render(React.createElement(Peeks)));
  t.after(async () => act(async () => peekRoot.unmount()));

  const subFirst = sessionTerminalId('sub-1');
  await act(async () =>
    runListener({
      sessionId: 'sub-1',
      terminalId: `${subFirst}:2`,
      tabs: [
        { id: subFirst, tab: 1, shell: 'pwsh' },
        { id: `${subFirst}:2`, tab: 2, shell: 'pwsh' },
      ],
    })
  );
  assert.equal(shown('lead').open, false, 'sub-agent run never opens owner dock');
  assert.equal(shown('lead').surface, '', 'owner surface unchanged');
  assert.equal(getSessionTerminalTabs('sub-1').tabs.length, 2, 'sub-agent tabs adopted');
  assert.equal(peeks.length, 1, 'Terminal · View peek line recorded on owner');
  assert.equal(peeks[0].childSessionId, 'sub-1');
  assert.equal(peeks[0].childName, '시장 조사');
  assert.equal(peeks[0].surface, 'terminal');
  assert.equal(peeks[0].tabId, `${subFirst}:2`);
  assert.equal(consumeTerminalFocus(`${subFirst}:2`), false);

  // User clicks the peek line: now the dock opens on sub-1's terminal and requests focus.
  await act(async () => revealSessionTerminalTab('sub-1', peeks[0].tabId));
  assert.equal(shown('lead').surface, 'terminal');
  assert.equal(sessionSurfaceSessionFor(shell.surfaces.sessionSurfaceSources, 'lead', 'terminal'), 'sub-1');
  assert.equal(consumeTerminalFocus(`${subFirst}:2`), true, 'clicking peek line focuses the terminal');
});

test("a session's last visualize tab closing clears its visualize view", async (t) => {
  const { applyVisualizeEvent, revealVisualizeTab } = await import('../visualize-store.ts');
  const { shell, shown } = await mountShell(t, {
    tabs: ['vz'],
    active: 'vz',
    host: { onVisualizeChanged: () => () => {} },
  });
  const tab = { id: 'v1', label: 'index.html', kind: 'html', panes: [], versions: [{ n: 1 }] };
  await act(async () =>
    applyVisualizeEvent({ sessionId: 'vz', state: { sessionId: 'vz', tabs: [tab], active: 'v1' } })
  );
  await act(async () => revealVisualizeTab('vz', 'v1'));
  assert.equal(shell.surfaces.sessionPanelViews.get('vz'), 'visualize');
  await act(async () =>
    applyVisualizeEvent({ sessionId: 'vz', state: { sessionId: 'vz', tabs: [], active: null, history: [] } })
  );
  assert.equal(shell.surfaces.sessionPanelViews.has('vz'), false);
  assert.equal(shown('vz').open, false, 'no empty frame stays');
});

/** useAppTabActions over a pane whose tabs the test sets; records what the
 *  Studio entry brings forward or opens. */
async function mountStudioEntry(t, leaves, focusedLeafId = 'leaf-1') {
  installTestDom(null, {
    jsdom: { url: 'about:blank' },
    expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent'],
  });
  const calls = { activated: [], opened: [], sessions: [] };
  let actions = null;
  function Harness() {
    actions = useAppTabActions({
      paneWorkspace: {
        leaves,
        focusedLeafId,
        focusedLeaf: leaves.find((leaf) => leaf.id === focusedLeafId),
        focusLeaf() {},
        activateTab: (leafId, key) => calls.activated.push([leafId, key]),
        openInFocused: (selection) => calls.opened.push(selection),
        splitFocused() {},
      },
      setTabs() {},
      closeSidebarPanels() {},
      setSessionSideSurface() {},
      paneSideDocks: { select() {}, temporarySelect() {} },
      closePaneRightRegion() {},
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
      openFileTab() {},
      openSession: async (sessionId) => {
        calls.sessions.push(sessionId);
      },
      activeProjectPath: '/p',
      openQuickOpen() {},
    });
    return null;
  }
  const root = createRoot(document.getElementById('root'));
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => act(async () => root.unmount()));
  return { calls, actions: () => actions };
}

test('single tab: the Sessions entry brings the pane’s conversation forward from behind Studio', async (t) => {
  const studioInFront = (behind) => ({
    id: 'leaf-1',
    tabs: [behind, { kind: 'studio', id: 'a' }],
    activeKey: 'studio:a',
  });
  const withSession = await mountStudioEntry(t, [studioInFront({ kind: 'session', id: 's1' })]);
  setSessionTabMode('single');
  t.after(() => setSessionTabMode('multiple'));
  withSession.actions().focusConversationTab();
  assert.deepEqual(withSession.calls.sessions, ['s1'], 'the session opens through the normal path');

  const draft = { kind: 'new', draftId: 'd1' };
  const withDraft = await mountStudioEntry(t, [studioInFront(draft)]);
  setSessionTabMode('single');
  withDraft.actions().focusConversationTab();
  assert.deepEqual(withDraft.calls.activated, [['leaf-1', navigationKey(draft)]]);

  // A conversation already in front stays; with multiple tabs the strip leads back, so the entry moves nothing.
  const inFront = await mountStudioEntry(t, [
    {
      id: 'leaf-1',
      tabs: [
        { kind: 'session', id: 's1' },
        { kind: 'studio', id: 'a' },
      ],
      activeKey: 'session:s1',
    },
  ]);
  setSessionTabMode('single');
  inFront.actions().focusConversationTab();
  setSessionTabMode('multiple');
  withSession.actions().focusConversationTab();
  assert.deepEqual([inFront.calls.sessions, inFront.calls.activated, withSession.calls.sessions], [[], [], ['s1']]);
});

test('the Studio entry brings an open Studio tab forward instead of opening another', async (t) => {
  const leaf = {
    id: 'leaf-1',
    tabs: [
      { kind: 'session', id: 's1' },
      { kind: 'studio', id: 'a' },
    ],
    activeKey: 'session:s1',
  };
  const { calls, actions } = await mountStudioEntry(t, [leaf]);
  actions().focusStudioTab();
  assert.deepEqual(calls.activated, [['leaf-1', 'studio:a']]);
  assert.deepEqual(calls.opened, [], 'no new Studio tab');
});

test('the Studio entry opens one Studio tab when none is open, and + still opens a new one each time', async (t) => {
  const leaf = { id: 'leaf-1', tabs: [{ kind: 'session', id: 's1' }], activeKey: 'session:s1' };
  const { calls, actions } = await mountStudioEntry(t, [leaf]);
  actions().focusStudioTab();
  assert.equal(calls.opened.length, 1);
  assert.equal(calls.opened[0].kind, 'studio');
  assert.deepEqual(calls.activated, []);
  actions().openStudioTab();
  assert.equal(calls.opened.length, 2);
  assert.notEqual(calls.opened[0].id, calls.opened[1].id);
});
