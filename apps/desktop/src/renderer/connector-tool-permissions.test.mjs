// A bot's per-tool connector permissions in its profile, over a stub host that holds the bot's own policy.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'Event', 'CustomEvent'],
});
dom.window.HTMLElement.prototype.scrollIntoView = () => {};
const { createRoot } = await import('react-dom/client');
const { AgentProfilePane } = await import('./AgentProfilePane.tsx');
test.after(() => dom.window.close());

const SERVERS_ONE = [{ name: 'gmail' }, { name: 'notion' }];
const TOOLS_ONE = ['gmail__search_emails', 'gmail__send_email', 'gmail__delete_thing', 'notion__search_pages'].map(
  (name) => ({ name: `mcp__${name}` })
);

const HIGH_RISK = new Set(['send_email']);

/** The host's connector API over `state.policy` ({ off, tools }): a tool answers its overridden permission, else its default (a high-risk
 *  tool asks, the rest run); a write replaces that one override and answers the policy. */
function connectorApi(state, servers, tools) {
  const parsed = tools.map(({ name }) => {
    const [, connector, tool] = /^mcp__(.+?)__(.+)$/.exec(name);
    return { connector, tool };
  });
  const overridden = ({ connector, tool }) => state.policy?.tools?.[connector]?.[tool];
  return {
    getAgentConnectors: async () =>
      servers.map(({ name }) => ({ id: name, enabled: !state.policy?.off?.includes(name) })),
    getAgentConnectorTools: async () =>
      parsed.map((entry) => ({
        ...entry,
        permission: overridden(entry) ?? (HIGH_RISK.has(entry.tool) ? 'needs_approval' : 'auto'),
        explicit: overridden(entry) !== undefined,
      })),
    getAgentAlwaysAllowedTools: async () => parsed.find((entry) => overridden(entry) === 'auto') ?? null,
    setAgentConnectorToolPermission: async (_agent, connector, tool, permission) => {
      state.policy = {
        ...state.policy,
        tools: { ...state.policy?.tools, [connector]: { ...state.policy?.tools?.[connector], [tool]: permission } },
      };
      return state.policy;
    },
  };
}

/** The profile over a host whose policy is `policy`; returns the policy getter and the writes. */
function host(policy, { second = false } = {}) {
  const state = { policy, writes: [] };
  const servers = second ? [...SERVERS_ONE, { name: 'gmail-2' }] : SERVERS_ONE;
  const tools = second ? [...TOOLS_ONE, { name: 'mcp__gmail-2__send_email' }] : TOOLS_ONE;
  const connectors = connectorApi(state, servers, tools);
  const api = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'getAgentDefinition') {
        return {
          value: { id: args[0], name: args[0], body: 'Work.', route: { provider: 'openai', model: 'm' }, persona: '' },
        };
      }
      if (typeof connectors[capability] === 'function') {
        if (capability === 'setAgentConnectorToolPermission') state.writes.push(args);
        return { value: await connectors[capability](...args) };
      }
      if (capability === 'getChannelSetup') return { value: { schedules: [], webhooks: [] } };
      return { value: true };
    },
    setModelRoute: async () => null,
  };
  return { api, state };
}
async function open(t, agentId, policy, { remote = false, second = false } = {}) {
  const { api, state } = host(policy, { second });
  if (remote) window.mixdogRemoteServer = 'wss://relay.test';
  const el = document.createElement('main');
  document.body.append(el);
  const root = createRoot(el);
  t.after(async () => {
    delete window.mixdogRemoteServer;
    await act(async () => root.unmount());
    el.remove();
  });
  await act(async () =>
    root.render(
      React.createElement(AgentProfilePane, { sessionId: `sess_home_${agentId}`, active: true, api, models: [] })
    )
  );
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  return { state };
}

const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
const row = (id) => document.querySelector(`[data-connector-switch="${id}"]`);
const expand = async (id) => {
  await act(async () => row(id).querySelector('button[aria-expanded]').click());
};
const PERMISSIONS = ['auto', 'needs_approval', 'disabled'];
const toolRow = (connector, tool) =>
  document.querySelector(`[data-connector-tools="${connector}"] [data-connector-tool="${tool}"]`);
const trigger = (connector, tool) => toolRow(connector, tool).querySelector('[role="combobox"]');
/** The tool's dropdown opened: its options in PERMISSIONS order. */
const options = async (connector, tool) => {
  const box = trigger(connector, tool);
  if (box.getAttribute('aria-expanded') !== 'true') await act(async () => box.click());
  return [...(document.getElementById(box.getAttribute('aria-controls'))?.querySelectorAll('[role="option"]') || [])];
};
const choose = async (connector, tool, permission) => {
  const option = (await options(connector, tool))[PERMISSIONS.indexOf(permission)];
  await act(async () => option.click());
};
const pressed = (connector, tool) => {
  const box = trigger(connector, tool);
  assert.equal(box.getAttribute('aria-label'), tool);
  return [toolRow(connector, tool).dataset.permission];
};

test('choosing Needs approval on a disabled tool changes exactly that tool and leaves other overrides', async (t) => {
  const { state } = await open(t, 'seed-bot', {
    off: [],
    tools: { gmail: { send_email: 'disabled', delete_thing: 'auto' } },
  });
  assert.match(row('gmail').textContent, /· 2 changed/);
  assert.equal(document.querySelector('[data-connector-tools]'), null, 'collapsed');
  await expand('gmail');
  assert.deepEqual(pressed('gmail', 'send_email'), ['disabled']);
  await choose('gmail', 'send_email', 'needs_approval');
  await settle();
  assert.deepEqual(state.writes, [['seed-bot', 'gmail', 'send_email', 'needs_approval']]);
  assert.deepEqual(state.policy.tools, { gmail: { send_email: 'needs_approval', delete_thing: 'auto' } });
  assert.deepEqual(pressed('gmail', 'send_email'), ['needs_approval']);
  assert.equal(trigger('gmail', 'send_email').textContent, 'Needs approval');
  assert.equal(document.querySelector('[data-connector-tool="send_email"] .connector-tool-name').title, 'send_email');
});

test('with a second account of the connector, the topmost entry is shown and a choice is sent for that connector, not the second account', async (t) => {
  const { state } = await open(
    t,
    'accounts-bot',
    { off: [], tools: { gmail: { send_email: 'auto' }, 'gmail-2': { send_email: 'disabled' } } },
    { second: true }
  );
  assert.match(row('gmail').textContent, /· 1 changed/);
  await expand('gmail');
  assert.deepEqual(pressed('gmail', 'send_email'), ['auto'], "the connector's own entry wins over gmail-2's");
  await choose('gmail', 'send_email', 'needs_approval');
  await settle();
  assert.deepEqual(state.writes, [['accounts-bot', 'gmail', 'send_email', 'needs_approval']], 'one write, for gmail');
  assert.deepEqual(pressed('gmail', 'send_email'), ['needs_approval']);
});
test('a tool with no override shows its effective permission', async (t) => {
  await open(t, 'default-bot', null);
  assert.doesNotMatch(row('gmail').textContent, /changed/);
  await expand('gmail');
  assert.deepEqual(pressed('gmail', 'search_emails'), ['auto']);
  assert.deepEqual(pressed('gmail', 'send_email'), ['needs_approval'], "a catalog connector's high-risk tool asks");
});

test('while the connector is off its tools are dimmed and cannot be changed, and keep their values', async (t) => {
  const { state } = await open(t, 'off-bot', {
    off: ['notion'],
    tools: { notion: { search_pages: 'needs_approval' } },
  });
  await expand('notion');
  const panel = document.querySelector('[data-connector-tools="notion"]');
  assert.ok(panel.hasAttribute('data-dim'));
  assert.deepEqual(pressed('notion', 'search_pages'), ['needs_approval']);
  assert.equal(trigger('notion', 'search_pages').disabled, true);
  assert.deepEqual(await options('notion', 'search_pages'), [], 'a disabled dropdown does not open');
  assert.deepEqual(state.writes, []);
});

test('on a remote surface the choices that would widen are disabled; narrowing still works', async (t) => {
  const { state } = await open(
    t,
    'remote-bot',
    { off: [], tools: { gmail: { send_email: 'needs_approval', delete_thing: 'disabled' } } },
    { remote: true }
  );
  await expand('gmail');
  const disabled = async (tool) => {
    const list = await options('gmail', tool);
    const off = PERMISSIONS.filter((_p, index) => list[index].disabled);
    await act(async () => trigger('gmail', tool).click());
    return off;
  };
  assert.deepEqual(await disabled('send_email'), ['auto']);
  assert.deepEqual(await disabled('delete_thing'), ['auto', 'needs_approval']);
  assert.deepEqual(await disabled('search_emails'), [], "a tool's default auto is not an override: it can only narrow");
  assert.ok(document.querySelector('[data-connector-tools-remote]'));
  await choose('gmail', 'send_email', 'disabled');
  await settle();
  assert.deepEqual(state.policy.tools.gmail.send_email, 'disabled');
});
