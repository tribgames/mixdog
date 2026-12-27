// The bot page's agent sessions: work groups and Lead rows (a bot's task session
// is a Lead like any other; there is no separate "Working" section).
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const [{ AgentActivityPane }, { resetDismissedShellJobsCache }, { publishAgentModeSessions }, orderStore] =
  await Promise.all([
    import('./AgentActivityPane.tsx'),
    import('./background-jobs-dismissed-store.ts'),
    import('./agent-chat-mode.ts'),
    import('./bot-order-store.ts'),
  ]);

const NOW = Date.now();
const poolLead = (id, extra = {}) => ({
  tag: `lead:${id}`,
  agent: 'lead',
  sessionId: id,
  ownerSessionId: id,
  status: 'running',
  stage: 'running',
  turnStartedAt: NOW - 65_000,
  ...extra,
});

function mount(t, pool, sessions, agentModeIds = [], unreadIds = []) {
  publishAgentModeSessions(agentModeIds.map((id) => ({ id, sessionMode: 'agent' })));
  t.after(() => publishAgentModeSessions([]));
  // The Agents section is hidden by default; these tests opt in like a user.
  orderStore.resetBotOrder();
  orderStore.setGroupHidden('agents', false);
  t.after(orderStore.resetBotOrder);
  const { dom, root } = installTestDom(t, {
    jsdom: { url: 'http://localhost/' },
    expose: ['HTMLElement', 'Element', 'Node', 'KeyboardEvent', 'MouseEvent', 'navigator'],
    rootId: 'root',
  });
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  resetDismissedShellJobsCache();
  dom.window.mixdogDesktop = { listAgentPool: async () => pool, subscribeAgentPool: () => () => {} };
  const opened = [];
  const render = () =>
    act(async () =>
      root.render(
        React.createElement(AgentActivityPane, {
          active: false,
          sessions,
          unreadSessionIds: new Set(unreadIds),
          onOpenLeadSession: (id) => opened.push(`lead:${id}`),
          onOpenSession: (id) => opened.push(id),
        })
      )
    );
  return { document: dom.window.document, window: dom.window, opened, render };
}

const coding = (id, extra = {}) => ({ id, title: `Code ${id}`, preview: '', updatedAt: 1, messageCount: 1, ...extra });
const child = (id, owner, extra = {}) => ({
  tag: `w:${id}`,
  agent: 'worker',
  sessionId: id,
  ownerSessionId: owner,
  parentSessionId: owner,
  status: 'running',
  stage: 'running',
  turnStartedAt: NOW - 5_000,
  ...extra,
});
// Sub-agents under a Lead row or a bot row: the chevron, the existing tree rows, keyboard, attention.
const subtree = (document, id) => document.querySelector(`[data-agent-subtree="${id}"]`);
const chevron = (document, rowSelector) => document.querySelector(`${rowSelector} > .agent-subtree-toggle`);
test('the Lead plate never opens the session: it toggles sub-agents or does nothing; the title opens', async (t) => {
  const m = mount(t, [poolLead('c1'), child('s1', 'c1'), poolLead('c2')], [coding('c1'), coding('c2')]);
  await m.render();
  const plate = (id) => m.document.querySelector(`[data-agent-lead="${id}"] .agent-lead-plate`);
  await act(async () => plate('c2').click());
  assert.deepEqual(m.opened, [], 'a plate without sub-agents does nothing');
  await act(async () => plate('c1').click());
  assert.deepEqual(m.opened, [], 'a plate with sub-agents never opens either');
  const toggle = chevron(m.document, '[data-agent-lead="c1"]');
  assert.equal(toggle.getAttribute('aria-expanded'), 'false');
  await act(async () => toggle.click());
  assert.equal(toggle.getAttribute('aria-expanded'), 'true', 'the toggle expands');
  assert.deepEqual(m.opened, [], 'toggling does not open');
  await act(async () => m.document.querySelector('[data-agent-lead="c2"] .agent-chat-title').click());
  assert.deepEqual(m.opened, ['lead:c2'], 'the title opens the session');
  await act(async () => m.document.querySelector('[data-agent-lead="c2"] .agent-chat-row-main').click());
  assert.deepEqual(m.opened, ['lead:c2', 'lead:c2'], 'the focusable row button still opens');
});

test('a sub-agent waiting for approval opens its parent and bubbles "!" to the Lead row', async (t) => {
  const m = mount(
    t,
    [poolLead('c1'), child('s1', 'c1', { awaitingUser: 'approval' }), poolLead('c2'), child('s3', 'c2')],
    [coding('c1'), coding('c2')]
  );
  await m.render();
  assert.equal(
    m.document.querySelector('[data-agent-lead="c1"] .agent-chat-status').dataset.kind,
    'attention-mark',
    'the Lead row shows the wait'
  );
  assert.ok(subtree(m.document, 'c1'), 'it opens by itself');
  assert.equal(subtree(m.document, 'c2'), null, 'a quiet Lead stays folded');
});
