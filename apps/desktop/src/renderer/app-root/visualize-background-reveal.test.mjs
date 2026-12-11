// A session's visualize reveal at its turn end (main's turn-hold flush publishes `reveal`) changes what is on screen
// only for a session the user is viewing: a background session's tab waits in that session.
import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';
import { useAppTabActions } from './use-app-tab-actions.ts';

/** The real session surfaces and pane docks under useAppTabActions, over one pane showing `active`; every pane
 *  navigation call is recorded. */
async function mountShell(t, { tabs, active }) {
  const { dom } = installTestDom(null, {
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent', 'localStorage'],
  });
  const host = { onVisualizeChanged: () => () => {} };
  window.mixdogDesktop = host;
  const { useSessionPaneSurfaces } = await import('../use-session-pane-surfaces.ts');
  const { usePaneSideDocks } = await import('../pane-side-dock-state.ts');
  const { sessionSideDockEntryForSession } = await import('../session-side-surface-policy.ts');
  const { agentPoolStore, startAgentPool } = await import('../agent-activity-model.ts');
  const { sectionStoreFor } = await import('../section-store.ts');
  startAgentPool(agentPoolStore(host));
  await sectionStoreFor(host)?.ready();
  const navigation = [];
  const record =
    (name) =>
    (...args) =>
      navigation.push([name, ...args]);
  const shell = { surfaces: null, docks: null };
  const leaf = { id: 'leaf-1', tabs: tabs.map((id) => ({ kind: 'session', id })), activeKey: `session:${active}` };
  function Harness() {
    shell.surfaces = useSessionPaneSurfaces();
    shell.docks = usePaneSideDocks({
      leafIds: ['leaf-1'],
      groups: [['session-diff'], ['visualize'], ['browser'], ['terminal']],
      sessionOf: () => active,
    });
    useAppTabActions({
      paneWorkspace: {
        leaves: [leaf],
        focusedLeafId: 'leaf-1',
        focusedLeaf: leaf,
        focusLeaf: record('focusLeaf'),
        activateTab: record('activateTab'),
        openInFocused: record('openInFocused'),
        splitFocused: record('splitFocused'),
      },
      setTabs: record('setTabs'),
      closeSidebarPanels() {},
      setSessionSideSurface: shell.surfaces.setSessionSideSurface,
      paneSideDocks: shell.docks,
      closePaneRightRegion() {},
      sessionPaneSurfaces: { ...shell.surfaces, browserSurfaces: { ensure() {} } },
      openFileTab: record('openFileTab'),
      openSession: async (...args) => {
        navigation.push(['openSession', ...args]);
      },
      activeProjectPath: '/p',
      openQuickOpen() {},
    });
    return null;
  }
  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => root.render(React.createElement(Harness)));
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
  return { shell, shown, navigation };
}

/** `sessionId`'s turn opened `v1` while it ran (held), then ended: main publishes the end with `reveal`. */
async function turnEndReveal(sessionId) {
  const { applyVisualizeEvent } = await import('../visualize-store.ts');
  const tab = { id: 'v1', label: 'mockup.html', kind: 'html', panes: [], versions: [{ n: 1 }] };
  await act(async () =>
    applyVisualizeEvent({
      sessionId,
      state: { sessionId, tabs: [], active: null, history: [] },
      held: true,
      heldSince: 1,
      heldCalls: ['call-1'],
    })
  );
  await act(async () =>
    applyVisualizeEvent({ sessionId, state: { sessionId, tabs: [tab], active: 'v1' }, reveal: true, tab: 'v1' })
  );
}

test('a background session’s turn-end reveal leaves the bot room on screen as it is', async (t) => {
  const { agentHomeSessionId } = await import(
    '../../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs'
  );
  const bot = agentHomeSessionId('helper');
  const { shown, navigation, shell } = await mountShell(t, { tabs: [bot], active: bot });
  const before = shown(bot);
  await turnEndReveal('lead-background');
  assert.deepEqual(navigation, [], 'no pane, tab or session changes');
  assert.deepEqual(shown(bot), before, 'the bot room’s dock is untouched');
  assert.equal(shell.surfaces.sessionPanelViews.has(bot), false);
});

test('a background session’s turn-end reveal leaves another session on screen as it is', async (t) => {
  const { shown, navigation, shell } = await mountShell(t, { tabs: ['lead-viewed'], active: 'lead-viewed' });
  const before = shown('lead-viewed');
  await turnEndReveal('lead-background-2');
  assert.deepEqual(navigation, [], 'no pane, tab or session changes');
  assert.deepEqual(shown('lead-viewed'), before, 'the viewed session’s dock is untouched');
  assert.equal(shell.surfaces.sessionPanelViews.has('lead-viewed'), false);
});
