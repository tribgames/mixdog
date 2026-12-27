import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  AgentProfilePane,
  BOT_DELETED_EVENT,
  WATCHER,
  dom,
  fakeApi,
  harness,
  models,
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
  await type(document.querySelector('textarea[aria-label="Personality"]'), '첫 봇 편집');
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
  assert.equal(document.querySelector('.changed-elsewhere'), null, "the first bot's refused save stays off the second");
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
