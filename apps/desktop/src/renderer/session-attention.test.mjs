import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Element', 'HTMLElement', 'KeyboardEvent', 'MouseEvent', 'Event', 'CustomEvent', 'navigator'],
});
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
globalThis.ResizeObserver = window.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
globalThis.MutationObserver ??= window.MutationObserver;

const { sessionAttention, strongestSessionAttention } = await import('../shared/session-attention.ts');
const { useVisibleSessions } = await import('./use-visible-sessions.ts');
const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
const { publishCatalogApprovalSessions } = await import('./session-catalog-approvals.ts');
const { WorkspaceTabStrip } = await import('./WorkspaceTabStrip.tsx');
test('one status per session, strongest first: needs you > failed > running > unread', () => {
  assert.equal(sessionAttention({ needsUser: true, failed: true, running: true, unread: true }), 'needs-you');
  assert.equal(sessionAttention({ failed: true, running: true, unread: true }), 'failed');
  assert.equal(sessionAttention({ running: true, unread: true }), 'running');
  assert.equal(sessionAttention({ unread: true }), 'unread');
  assert.equal(sessionAttention({}), '');
  assert.equal(strongestSessionAttention(['unread', '', 'running', 'failed']), 'failed');
  assert.equal(strongestSessionAttention(['', '']), '');
});

function Visible({ ids }) {
  useVisibleSessions(ids);
  return null;
}

async function render(element) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(element));
  return {
    host,
    async unmount() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

test('a background tab whose session waits on approval shows needs you from the catalog alone', async () => {
  window.mixdogDesktop = {
    listAgentPool: async () => [],
    subscribeAgentPool: () => () => {},
  };
  defaultSessionLaneStore.clear();
  const tab = (id) => ({ key: `session:${id}`, title: id, selection: { kind: 'session', id } });
  const tabs = ['open', 'background'].map(tab);
  const view = await render(
    React.createElement(WorkspaceTabStrip, {
      tabs,
      activeKey: tabs[0].key,
      workingSessionIds: new Set(['open', 'background']),
      onSelectTab() {},
      onCloseTab() {},
      onReorderTab() {},
      onNewTask() {},
    })
  );
  try {
    // No lane frame ever reaches `background`: only its catalog row says it waits.
    await act(async () => {
      publishCatalogApprovalSessions([
        { id: 'open', title: 'open', preview: '', updatedAt: 1, messageCount: 2, working: true },
        {
          id: 'background',
          title: 'background',
          preview: '',
          updatedAt: 1,
          messageCount: 2,
          working: true,
          awaitingApproval: true,
        },
      ]);
    });
    const cell = (id) => view.host.querySelector(`.workspace-tab[data-tab-key="session:${id}"]`);
    assert.equal(cell('background').dataset.attention, 'needs-you');
    assert.equal(cell('background').querySelector('.workspace-tab-status'), null, 'no spinner over the mark');
    assert.equal(cell('open').dataset.attention, 'running');
  } finally {
    await view.unmount();
    publishCatalogApprovalSessions([]);
  }
});

test('a pane left behind keeps no stale needs-you: an answer elsewhere or a lost daemon clears it', async () => {
  window.mixdogDesktop = {
    listAgentPool: async () => [],
    subscribeAgentPool: () => () => {},
  };
  defaultSessionLaneStore.clear();
  const tab = (id) => ({ key: `session:${id}`, title: id, selection: { kind: 'session', id } });
  const tabs = ['asks', 'other'].map(tab);
  const row = (id, extra = {}) => ({
    id,
    title: id,
    preview: '',
    updatedAt: 1,
    messageCount: 2,
    working: true,
    ...extra,
  });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const show = (ids) =>
    act(async () =>
      root.render(
        React.createElement(
          React.Fragment,
          null,
          React.createElement(Visible, { ids }),
          React.createElement(WorkspaceTabStrip, {
            tabs,
            activeKey: `session:${ids[0]}`,
            workingSessionIds: new Set(['asks', 'other']),
            onSelectTab() {},
            onCloseTab() {},
            onReorderTab() {},
            onNewTask() {},
          })
        )
      )
    );
  const attention = () => host.querySelector('.workspace-tab[data-tab-key="session:asks"]').dataset.attention;
  try {
    // Shown in a pane, the approval arrives on its lane.
    await show(['asks']);
    await act(async () => {
      defaultSessionLaneStore.apply({
        sessionId: 'asks',
        frameSource: 'live',
        snapshot: { sessionId: 'asks', busy: true, toolApproval: { id: 'ap', tool: 'shell' } },
      });
      publishCatalogApprovalSessions([row('asks', { awaitingApproval: true }), row('other')]);
    });
    assert.equal(attention(), 'needs-you');
    // Switched away: the lane stays cached with its last frame; the catalog speaks.
    await show(['other']);
    assert.ok(defaultSessionLaneStore.get('asks')?.toolApproval, 'the retained lane still holds the card');
    assert.equal(attention(), 'needs-you');
    // Answered on the phone: the catalog clears it, the stale lane does not keep it.
    await act(async () => publishCatalogApprovalSessions([row('asks'), row('other')]));
    assert.equal(attention(), 'running');
    // Waiting again, then the daemon is lost: the host strips the flag from its catalog.
    await act(async () => publishCatalogApprovalSessions([row('asks', { awaitingApproval: true }), row('other')]));
    assert.equal(attention(), 'needs-you');
    await act(async () =>
      publishCatalogApprovalSessions([row('asks', { working: false }), row('other', { working: false })])
    );
    assert.equal(attention(), 'running', 'no needs-you survives the disconnect');
  } finally {
    await act(async () => root.unmount());
    host.remove();
    publishCatalogApprovalSessions([]);
    defaultSessionLaneStore.clear();
  }
});
