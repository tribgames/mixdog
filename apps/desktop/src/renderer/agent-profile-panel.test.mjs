import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  AgentPanel,
  AgentProfilePane,
  BOT_DELETED_EVENT,
  OPEN_AGENT_PANEL_EVENT,
  WATCHER,
  agentContactMenuItems,
  agentPanelTab,
  dom,
  fakeApi,
  harness,
  models,
  openAgentProfile,
  publishAgentModeSessions,
  setAgentPanelTab,
  settle,
  type,
  useDockPanelActions,
} from './agent-profile-fixtures.mjs';

test.after(() => dom.window.close());

test('the dock header ⋯ actions: 끄기, then 삭제 after a separator (confirmed); none for Mixy', async (t) => {
  const render = harness(t);
  const { api, calls } = fakeApi(WATCHER);
  const answers = [false, true];
  const asked = [];
  let actions = [];
  const Probe = () => {
    actions = useDockPanelActions('leaf-1');
    return null;
  };
  await render(
    React.createElement(
      React.Fragment,
      null,
      React.createElement(Probe),
      React.createElement(AgentProfilePane, {
        sessionId: 'sess_home_github-watcher',
        active: true,
        api,
        models,
        leafId: 'leaf-1',
        confirm: (message) => {
          asked.push(message);
          return answers.shift();
        },
      })
    )
  );
  await settle();
  assert.deepEqual(
    actions.map((action) => [action.label, Boolean(action.separatorBefore), Boolean(action.danger)]),
    [
      ['Reset conversation', false, false],
      ['Turn off', false, false],
      ['Delete', true, true],
    ]
  );
  await act(async () => actions[2].onSelect());
  await settle();
  assert.equal(
    calls.filter(([name]) => name === 'deleteAgentDefinition').length,
    0,
    'a declined confirm deletes nothing'
  );
  const closed = [];
  const onDeleted = (event) => closed.push(event.detail.sessionId);
  window.addEventListener(BOT_DELETED_EVENT, onDeleted);
  t.after(() => window.removeEventListener(BOT_DELETED_EVENT, onDeleted));
  await act(async () => actions[2].onSelect());
  await settle();
  assert.deepEqual(
    calls.filter(([name]) => name === 'deleteAgentDefinition'),
    [['deleteAgentDefinition', 'github-watcher']]
  );
  assert.match(asked[0], /GitHub 감시/);
  assert.deepEqual(actions, [], 'a deleted agent leaves no menu');
  assert.deepEqual(closed, ['sess_home_github-watcher'], "the bot's chat tabs are told to close");
});

test("a deleted bot's profile says so: no load, no raw not-found error", async (t) => {
  const render = harness(t);
  const { api, calls } = fakeApi(WATCHER);
  publishAgentModeSessions([{ id: 'sess_home_github-watcher', agentDeleted: true }]);
  t.after(() => publishAgentModeSessions([]));
  await render(
    React.createElement(AgentProfilePane, { sessionId: 'sess_home_github-watcher', active: true, api, models })
  );
  await settle();
  assert.equal(document.querySelector('.utility-dock-empty')?.textContent, 'This bot was deleted.');
  assert.equal(document.querySelector('.agent-profile'), null);
  assert.deepEqual(
    calls.filter(([name]) => name === 'getAgentDefinition'),
    [],
    'the gone definition is never read'
  );
});

test('the profile panel moving to another bot stays mounted: the previous page holds, inert, until the next is read', async (t) => {
  const render = harness(t);
  let release;
  const held = new Promise((resolve) => {
    release = resolve;
  });
  const definitions = {
    'switch-first': { ...WATCHER, id: 'switch-first', name: '첫 번째 봇' },
    'switch-second': { ...WATCHER, id: 'switch-second', name: '두 번째 봇' },
  };
  const { api: base } = fakeApi(WATCHER);
  const api = {
    ...base,
    invokeCapability: async (request) => {
      if (request.capability === 'getAgentDefinition') {
        if (request.args[0] === 'switch-second') await held;
        return { value: definitions[request.args[0]] };
      }
      return base.invokeCapability(request);
    },
  };
  setAgentPanelTab('profile');
  const pane = (sessionId) => React.createElement(AgentPanel, { sessionId, active: true, api });
  await render(pane('sess_home_switch-first'));
  await settle();
  const page = document.querySelector('.agent-profile');
  assert.match(page.querySelector('.agent-profile-hero').textContent, /첫 번째 봇/);
  await render(pane('sess_home_switch-second'));
  assert.equal(document.querySelector('.agent-profile'), page, 'no remount, no loading frame');
  assert.equal(page.hasAttribute('inert'), true, 'the previous bot cannot be edited meanwhile');
  assert.match(page.querySelector('.agent-profile-hero').textContent, /첫 번째 봇/);
  release();
  await settle();
  assert.equal(document.querySelector('.agent-profile'), page);
  assert.equal(page.hasAttribute('inert'), false);
  assert.match(page.querySelector('.agent-profile-hero').textContent, /두 번째 봇/);
});

test('a save or delete that ends after the panel moved to another bot lands on the bot it began for, not the shown one', async (t) => {
  const render = harness(t);
  const definitions = {
    'land-first': { ...WATCHER, id: 'land-first', name: '첫 봇', revision: 'rev-1' },
    'land-second': { ...WATCHER, id: 'land-second', name: '둘째 봇' },
  };
  const gates = {};
  const gate = (name) =>
    new Promise((resolve, reject) => {
      gates[name] = { resolve, reject };
    });
  const { api: base, calls } = fakeApi(WATCHER);
  const api = {
    ...base,
    invokeCapability: async (request) => {
      if (request.capability === 'getAgentDefinition') {
        calls.push([request.capability, ...request.args]);
        return { value: definitions[request.args[0]] };
      }
      if (request.capability === 'saveAgentDefinition') {
        await gate('save');
        throw new Error('AGENT_DEFINITION_CONFLICT: agent "land-first" changed since it was loaded');
      }
      if (request.capability === 'deleteAgentDefinition') return gate('delete').then(() => ({ value: true }));
      return base.invokeCapability(request);
    },
  };
  let actions = [];
  const Probe = () => {
    actions = useDockPanelActions('leaf-land');
    return null;
  };
  const pane = (sessionId) =>
    React.createElement(
      React.Fragment,
      null,
      React.createElement(Probe),
      React.createElement(AgentProfilePane, {
        sessionId,
        active: true,
        api,
        models,
        leafId: 'leaf-land',
        confirm: () => true,
      })
    );
  const hero = () => document.querySelector('.agent-profile-hero')?.textContent ?? '';
  await render(pane('sess_home_land-first'));
  await settle();
  await type(document.querySelector('textarea[aria-label="PERSONA.md"]'), '첫 봇 편집');
  await act(async () =>
    document
      .querySelector('.agent-profile-form')
      .dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
  );
  await render(pane('sess_home_land-second'));
  await settle();
  assert.match(hero(), /둘째 봇/);
  const secondReads = calls.filter(([name, id]) => name === 'getAgentDefinition' && id === 'land-second').length;
  await act(async () => gates.save.resolve());
  await settle();
  assert.equal(
    document.querySelector('.agent-profile-conflict'),
    null,
    "the first bot's refused save stays off the second"
  );
  assert.doesNotMatch(document.body.textContent, /Couldn't save/);
  assert.equal(
    calls.filter(([name, id]) => name === 'getAgentDefinition' && id === 'land-second').length,
    secondReads,
    'the second bot is not reloaded'
  );

  await render(pane('sess_home_land-first'));
  await settle();
  await act(async () => actions.find((action) => action.id === 'agent-delete').onSelect());
  await render(pane('sess_home_land-second'));
  await settle();
  await act(async () => gates.delete.resolve());
  await settle();
  assert.doesNotMatch(document.body.textContent, /This bot was deleted/, 'the shown bot is not the deleted one');
  assert.match(hero(), /둘째 봇/);
});

test('switching to a bot not read yet holds the previous bot in every part: profile, check-ins, connectors', async (t) => {
  const render = harness(t);
  let release;
  const held = new Promise((resolve) => {
    release = resolve;
  });
  const definitions = {
    'held-first': { ...WATCHER, id: 'held-first', name: '첫 봇' },
    'held-second': { ...WATCHER, id: 'held-second', name: '둘째 봇' },
  };
  const connectors = {
    'held-first': [{ id: 'github', enabled: true }],
    'held-second': [
      { id: 'github', enabled: true },
      { id: 'notion', enabled: true },
    ],
  };
  const { api: base } = fakeApi(WATCHER);
  const api = {
    ...base,
    invokeCapability: async (request) => {
      const [id] = request.args;
      if (request.capability === 'getAgentDefinition') {
        if (id === 'held-second') await held;
        return { value: definitions[id] };
      }
      if (request.capability === 'getAgentConnectors') return { value: connectors[id] };
      if (request.capability === 'getHeartbeatSettings') return { value: { heartbeat: id === 'held-first' } };
      return base.invokeCapability(request);
    },
  };
  const pane = (sessionId) => React.createElement(AgentProfilePane, { sessionId, active: true, api, models });
  const heartbeat = () => document.querySelector('[data-heartbeat-switch] input').checked;
  const switches = () => document.querySelectorAll('[data-connector-switches="agent"] input[type="checkbox"]').length;
  await render(pane('sess_home_held-first'));
  await settle();
  assert.equal(heartbeat(), true);
  assert.equal(switches(), 1);
  await render(pane('sess_home_held-second'));
  await settle();
  assert.match(document.querySelector('.agent-profile-hero').textContent, /첫 봇/);
  assert.equal(heartbeat(), true, "the held page keeps the first bot's check-ins");
  assert.equal(switches(), 1, "the held page keeps the first bot's connectors");
  release();
  await settle();
  await settle();
  assert.match(document.querySelector('.agent-profile-hero').textContent, /둘째 봇/);
  assert.equal(heartbeat(), false);
  assert.equal(switches(), 2);
});

test('a contact row menu: profile, off, delete, and no open in tab; Mixy has no off or delete', () => {
  const handlers = { onOpen() {}, onProfile() {} };
  const ids = (contact) => agentContactMenuItems(contact, handlers).map((item) => item.id);
  assert.deepEqual(ids({ agentId: 'github-watcher', name: 'GitHub 감시', mixy: false }), [
    'agent-profile',
    'agent-rename',
    'agent-turn-off',
    'agent-delete',
  ]);
  assert.deepEqual(ids({ agentId: 'lead', name: 'Mixy', mixy: true }), ['agent-profile', 'agent-rename']);
  const opened = [];
  const [profile] = agentContactMenuItems(
    { agentId: 'lead', name: 'Mixy', mixy: true },
    {
      onOpen() {},
      onProfile: (contact) => opened.push(contact.agentId),
    }
  );
  profile.onSelect();
  assert.deepEqual(opened, ['lead']);
});

test('the dock panel switches 프로필 · 루틴, remembers the tab, and "프로필 보기" brings 프로필 back', async (t) => {
  const render = harness(t);
  const { api } = fakeApi(WATCHER);
  setAgentPanelTab('profile');
  await render(React.createElement(AgentPanel, { sessionId: 'sess_home_github-watcher', active: true, api }));
  await settle();
  const tabs = () => [...document.querySelectorAll('.agent-panel-tabs > [role="tab"]')];
  assert.deepEqual(
    tabs().map((tab) => tab.textContent),
    ['Profile', 'Routines']
  );
  assert.ok(document.querySelector('.agent-profile'));
  await act(async () => tabs()[1].click());
  await settle();
  const view = (selector) => document.querySelector(selector).closest('.agent-panel-view');
  assert.ok(view('.agent-profile').hidden, 'the profile stays mounted, hidden');
  assert.equal(view('.routines-pane').hidden, false);
  assert.equal(tabs()[1].getAttribute('aria-selected'), 'true');
  assert.equal(agentPanelTab(), 'routines', 'the last-used tab is kept for the dock toggle');
  assert.equal(dom.window.localStorage.getItem('mixdog.desktop.agent-panel-tab.v1'), 'routines');

  const requests = [];
  const listen = (event) => requests.push(event.detail.sessionId);
  dom.window.addEventListener(OPEN_AGENT_PANEL_EVENT, listen);
  t.after(() => dom.window.removeEventListener(OPEN_AGENT_PANEL_EVENT, listen));
  await act(async () => openAgentProfile('sess_home_github-watcher'));
  await settle();
  assert.deepEqual(requests, ['sess_home_github-watcher'], 'the pane surfaces open that thread’s panel');
  assert.equal(view('.agent-profile').hidden, false, 'on 프로필');
  assert.ok(view('.routines-pane').hidden);
});

test('the 프로필 · 루틴 tabs switch with the arrow keys and Home, focus following the selected tab', async (t) => {
  const render = harness(t);
  const { api } = fakeApi(WATCHER);
  setAgentPanelTab('profile');
  await render(React.createElement(AgentPanel, { sessionId: 'sess_home_github-watcher', active: true, api }));
  await settle();
  const tabs = () => [...document.querySelectorAll('.agent-panel-tabs > [role="tab"]')];
  const press = (key) =>
    act(async () => {
      document.activeElement.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key, bubbles: true }));
    });
  await act(async () => tabs()[0].focus());
  await press('ArrowRight');
  await settle();
  assert.equal(agentPanelTab(), 'routines');
  assert.equal(tabs()[1].getAttribute('aria-selected'), 'true');
  assert.equal(document.activeElement, tabs()[1]);
  await press('Home');
  await settle();
  assert.equal(agentPanelTab(), 'profile');
  assert.equal(document.activeElement, tabs()[0]);
});
