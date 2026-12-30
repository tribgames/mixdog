// The agent panel: 프로필 · 루틴 tabs, the profile's inline edit (face,
// persona, model) saved through the existing paths, Mixy's name and face
// (agents/lead/agent.json), "대화 새로 시작" behind a confirmation, and the contact row's menu.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  AgentProfilePane,
  WATCHER,
  button,
  dom,
  fakeApi,
  harness,
  models,
  openLook,
  pickModel,
  settle,
  type,
} from './agent-profile-fixtures.mjs';
import { publishAgentModeSessions } from './agent-chat-mode.ts';
import { announceSetupChange } from './setup-change-refresh.ts';
test.after(() => dom.window.close());

test('the profile edit saves the face, persona and model through saveAgentDefinition', async (t) => {
  const render = harness(t);
  const { api, calls } = fakeApi(WATCHER);
  await render(
    React.createElement(AgentProfilePane, { sessionId: 'sess_home_github-watcher', active: true, api, models })
  );
  await settle();
  await openLook();
  await act(async () => document.querySelector('[data-color="#f2c94c"]').click());
  await act(async () => document.querySelector('[data-species="corgi"]').click());
  assert.equal(document.querySelector('.agent-profile-avatar').dataset.look, 'corgi-collar-calm');
  await type(document.querySelector('textarea[aria-label="Personality"]'), '반말로 친근하게');
  await pickModel('Second model');
  await act(async () =>
    document
      .querySelector('.agent-profile-form')
      .dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
  );
  await settle();
  const save = calls.find(([capability]) => capability === 'saveAgentDefinition');
  assert.ok(save, 'saved through the agent editor');
  const payload = save[1];
  assert.equal(payload.id, 'github-watcher');
  assert.equal(payload.name, 'GitHub 감시');
  assert.deepEqual(payload.avatar, {
    kind: 'mascot',
    species: 'corgi',
    accessory: 'collar',
    expression: 'calm',
    color: '#f2c94c',
  });
  assert.equal(payload.persona, '반말로 친근하게');
  assert.equal(payload.route.provider, 'anthropic');
  assert.equal(payload.route.model, 'second-model');
  assert.equal(payload.body, 'Work.', 'the AGENT.md body is kept');
  assert.equal(
    calls.filter(([capability]) => capability === 'getAgentDefinition').length,
    2,
    'the profile re-reads after the save'
  );
});

test('a save over an agent changed elsewhere is refused; the edits stay until "다시 불러오기"', async (t) => {
  const render = harness(t);
  const { api, calls } = fakeApi({ ...WATCHER, revision: 'rev-1' });
  const save = api.invokeCapability;
  api.invokeCapability = async (request) => {
    if (request.capability !== 'saveAgentDefinition') return save(request);
    calls.push([request.capability, ...request.args]);
    throw new Error('AGENT_DEFINITION_CONFLICT: agent "github-watcher" changed since it was loaded');
  };
  await render(
    React.createElement(AgentProfilePane, { sessionId: 'sess_home_github-watcher', active: true, api, models })
  );
  await settle();
  const persona = () => document.querySelector('textarea[aria-label="Personality"]');
  await type(persona(), '내 편집');
  await act(async () =>
    document
      .querySelector('.agent-profile-form')
      .dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
  );
  await settle();
  const sent = calls.find(([name]) => name === 'saveAgentDefinition')[1];
  assert.equal(sent.expectedRevision, 'rev-1', 'the profile sends back the revision it loaded');
  const notice = document.querySelector('.changed-elsewhere');
  assert.ok(notice, 'the conflict is shown');
  assert.match(notice.textContent, /Changed elsewhere · Load again/);
  assert.equal(persona().value, '내 편집', 'the unsaved edit stays visible');
  assert.ok(document.querySelector('.agent-profile-footer'), 'still dirty: Save and Cancel stay');
  const loads = () => calls.filter(([name]) => name === 'getAgentDefinition').length;
  assert.equal(loads(), 1, 'nothing reloads by itself');
  await act(async () => notice.querySelector('button').click());
  await settle();
  assert.equal(loads(), 2);
  assert.equal(document.querySelector('.changed-elsewhere'), null);
  assert.equal(persona().value, '', 'the reload shows the stored profile');
});

test('a bot another client changed shows at once, and an edit being typed here is kept', async (t) => {
  const render = harness(t);
  const definition = { ...WATCHER, id: 'changed-elsewhere', revision: 'rev-1' };
  const { api, calls } = fakeApi(definition);
  await render(
    React.createElement(AgentProfilePane, { sessionId: 'sess_home_changed-elsewhere', active: true, api, models })
  );
  await settle();
  const changedElsewhere = async (next) => {
    Object.assign(definition, next);
    await act(async () => announceSetupChange('settings_changed'));
    await settle();
  };
  const persona = () => document.querySelector('textarea[aria-label="Personality"]');
  const name = () => document.querySelector('input[name="agent-name"]').value;
  await changedElsewhere({ name: 'Renamed', revision: 'rev-2' });
  assert.equal(name(), 'Renamed');
  assert.equal(document.querySelector('.changed-elsewhere'), null);

  await type(persona(), '내 편집');
  await changedElsewhere({});
  assert.equal(document.querySelector('.changed-elsewhere'), null, 'nothing changed: nothing to tell');
  await changedElsewhere({ name: 'Again', revision: 'rev-3' });
  assert.equal(persona().value, '내 편집', 'the typing stays');
  assert.match(document.querySelector('.changed-elsewhere').textContent, /Changed elsewhere · Load again/);
  assert.equal(calls.filter(([call]) => call === 'getAgentDefinition').length, 4);
  await act(async () => button('Cancel').click());
  await settle();
  assert.equal(name(), 'Again', 'giving the edit up shows the stored bot');
  assert.equal(document.querySelector('.changed-elsewhere'), null);
});

test('a change by another client while a save runs here is read once that save has failed', async (t) => {
  const render = harness(t);
  const definition = { ...WATCHER, id: 'busy-bot', revision: 'rev-1' };
  const { api } = fakeApi(definition);
  const invoke = api.invokeCapability;
  let fail;
  api.invokeCapability = (request) =>
    request.capability === 'saveAgentDefinition'
      ? new Promise((_resolve, reject) => {
          fail = () => reject(new Error('the disk is full'));
        })
      : invoke(request);
  await render(React.createElement(AgentProfilePane, { sessionId: 'sess_home_busy-bot', active: true, api, models }));
  await settle();
  const persona = () => document.querySelector('textarea[aria-label="Personality"]');
  await type(persona(), 'My edit');
  await act(async () =>
    document
      .querySelector('.agent-profile-form')
      .dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
  );
  Object.assign(definition, { name: 'Theirs', revision: 'rev-2' });
  await act(async () => announceSetupChange('settings_changed'));
  await settle();
  assert.equal(document.querySelector('.changed-elsewhere'), null);
  await act(async () => fail());
  await settle();
  assert.equal(persona().value, 'My edit');
  assert.match(document.querySelector('.changed-elsewhere')?.textContent ?? '', /Changed elsewhere · Load again/);
});

test('a bot deleted elsewhere while it is being edited keeps the edits, with nothing to apply them to', async (t) => {
  const render = harness(t);
  const { api } = fakeApi({ ...WATCHER, id: 'deleted-elsewhere' });
  await render(
    React.createElement(AgentProfilePane, { sessionId: 'sess_home_deleted-elsewhere', active: true, api, models })
  );
  await settle();
  const persona = () => document.querySelector('textarea[aria-label="Personality"]');
  await type(persona(), 'My edit');
  t.after(() => publishAgentModeSessions([]));
  await act(async () => publishAgentModeSessions([{ id: 'sess_home_deleted-elsewhere', agentDeleted: true }]));
  assert.equal(persona()?.value, 'My edit');
  assert.equal(document.querySelector('.changed-elsewhere').textContent, 'This bot was deleted.');
  assert.equal(button('Apply').disabled, true);
});

test('a bot profile shows and saves its fallback models; a route without any stays untouched', async (t) => {
  const render = harness(t);
  const second = { provider: 'anthropic', model: 'second-model' };
  const { api, calls } = fakeApi({ ...WATCHER, route: { ...WATCHER.route, fallbacks: [second] } });
  await render(
    React.createElement(AgentProfilePane, { sessionId: 'sess_home_github-watcher', active: true, api, models })
  );
  await settle();
  assert.equal(document.querySelectorAll('.agent-profile .route-chain-row').length, 2);
  assert.ok(document.querySelector('.agent-profile [aria-label="Add fallback model"]'));
  assert.equal(document.querySelector('.agent-profile-footer'), null, 'loading the chain is not a change');
  await act(async () => document.querySelector('.agent-profile [aria-label="Remove model 2"]').click());
  await act(async () =>
    document
      .querySelector('.agent-profile-form')
      .dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
  );
  await settle();
  const save = calls.find(([capability]) => capability === 'saveAgentDefinition');
  assert.deepEqual(save[1].route.fallbacks, [], 'an emptied chain is saved explicitly');
  const thread = calls.find(([name]) => name === 'setModelRoute');
  assert.equal(thread[2], 'sess_home_github-watcher', 'the open thread follows from its next turn');
});
