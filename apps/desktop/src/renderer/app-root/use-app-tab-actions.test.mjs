import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';
import { useAppTabActions } from './use-app-tab-actions.ts';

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
