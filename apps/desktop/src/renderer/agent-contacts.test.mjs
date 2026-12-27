// Agents as contacts: Mixy pinned first, then each user-facing agent over its
// one home thread, then the work sessions; each contact row's preview, time
// and single status.
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const [{ AgentActivityPane }] = await Promise.all([import('./AgentActivityPane.tsx')]);

const AGENTS = [
  { id: 'maintainer', label: 'Maintainer', locked: true, route: { provider: 'openai', model: 'gpt-5' } },
  {
    id: 'github-watcher',
    custom: true,
    kind: 'bot',
    description: 'Watches the repository',
    definition: { name: 'GitHub Watcher' },
    route: { provider: 'anthropic', model: 'claude-x' },
    avatar: { kind: 'mascot', variant: 'perky-calm-collar', color: '#5b9bff' },
  },
  { id: 'translator', custom: true, kind: 'bot', label: 'Translator', route: { provider: 'openai', model: 'gpt-5' } },
  { id: 'off', custom: true, kind: 'bot', disabled: true, label: 'Off' },
  // Shipped starter roles are sub-agents, never contacts, even when on.
  { id: 'worker', custom: true, label: 'Worker', route: { provider: 'openai', model: 'gpt-5' } },
  { id: 'reviewer', custom: true, label: 'Reviewer', route: { provider: 'openai', model: 'gpt-5' } },
];
const work = { id: 'lead-a', title: 'Fix the release', preview: '', updatedAt: 1, messageCount: 1 };

function mount(t, { agents = AGENTS, pool = [], sessions = [work], unreadSessionIds } = {}) {
  const { dom, root } = installTestDom(t, {
    jsdom: { url: 'http://localhost/' },
    expose: ['HTMLElement', 'Element', 'Node', 'KeyboardEvent', 'MouseEvent', 'navigator'],
    rootId: 'root',
  });
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  const homeOpens = [];
  dom.window.mixdogDesktop = {
    listAgentPool: async () => pool,
    subscribeAgentPool: () => () => {},
    invokeCapability: async ({ capability }) => {
      if (capability === 'listAgents') return { value: agents };
      // the Agents section is hidden by default
      if (capability === 'getBotOrder') return { value: { order: ['shown:agents'] } };
      return { value: null };
    },
    openAgentHome: async (agentId) => {
      homeOpens.push(agentId);
      return { sessionId: `sess_home_${agentId}` };
    },
  };
  const opened = [];
  const render = () =>
    act(async () =>
      root.render(
        React.createElement(AgentActivityPane, {
          active: true,
          sessions,
          unreadSessionIds,
          onOpenLeadSession: (id) => opened.push(['lead', id]),
          onOpenSession: (id, title) => opened.push(['thread', id, title]),
        })
      )
    );
  return { document: dom.window.document, opened, homeOpens, render };
}

test('the pane paints the contacts, no ordinary session work, and a contact opens its home thread', async (t) => {
  const pool = [{ tag: 'lead:lead-a', agent: 'lead', sessionId: 'lead-a', ownerSessionId: 'lead-a', status: 'idle' }];
  const { document, opened, homeOpens, render } = mount(t, { pool });
  await render();
  await render();
  const order = [...document.querySelectorAll('[data-agent-contact], .agent-chat-divider, .agent-activity-group')].map(
    (node) => node.dataset.agentContact || node.dataset.agentOwnerSessionId || node.getAttribute('aria-label')
  );
  // An ordinary coding session's work stays with that session: no work group, only its
  // finished Lead resting in the Leads block (inside the pane window).
  assert.deepEqual(order, ['lead', 'github-watcher', 'translator', 'off', 'Leads']);
  const mixy = document.querySelector('[data-agent-contact="lead"]');
  assert.equal(mixy.querySelector('.agent-chat-title').textContent, 'Mixy');
  assert.doesNotMatch(mixy.textContent, /@/, 'no handle is shown');
  assert.ok(mixy.querySelector('.agent-contact-badge'), 'Mixy carries the star badge');
  // The mascot replaces the provider mark, on its full grid (whole pixels a cell).
  const face = mixy.querySelector('svg.agent-contact-mascot');
  assert.equal(face.getAttribute('viewBox'), '0 0 16 12');
  assert.equal(face.dataset.look, 'mixy-none-calm');
  assert.equal(face.getAttribute('shape-rendering'), 'crispEdges');
  // A name-only row (fresh Mixy) has no empty second line: the name centres.
  assert.deepEqual(
    [...mixy.querySelector('.agent-contact-body').children].map((node) => node.className),
    ['agent-chat-title'],
    'a name-only row holds just the name'
  );
  assert.equal(mixy.dataset.nameOnly, 'true');
  assert.equal(mixy.querySelector('.agent-chat-time'), null, 'no messages, no time');
  const watcher = document.querySelector('[data-agent-contact="github-watcher"]');
  assert.deepEqual(
    [...watcher.querySelector('.agent-contact-body').children].map((node) => node.className),
    ['agent-chat-title', 'agent-chat-preview']
  );
  assert.equal(watcher.dataset.nameOnly, undefined);
  assert.equal(watcher.querySelector('svg.agent-contact-mascot').dataset.look, 'shepherd-collar-calm');
  await act(async () => mixy.querySelector('.agent-chat-row-main').click());
  assert.deepEqual(homeOpens, ['lead']);
  assert.deepEqual(opened, [['thread', 'sess_home_lead', 'Mixy']]);
});
