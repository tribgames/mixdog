import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  AgentProfilePane,
  button,
  dom,
  fakeApi,
  harness,
  models,
  openLook,
  pickModel,
  resetConversation,
  settle,
  type,
  useDockPanelActions,
} from './agent-profile-fixtures.mjs';

test.after(() => dom.window.close());

/** The words of the buttons under an instruction file's field. */
const actionsOf = (label) =>
  [
    ...document
      .querySelector(`textarea[aria-label="${label}"]`)
      .closest('.mx-field-item')
      .querySelectorAll('.agent-instruction-actions button'),
  ].map((node) => node.textContent.trim());

test("Mixy's name and face are editable; its model is its own (never the Lead route), the rest its own files", async (t) => {
  const render = harness(t);
  const { api, calls } = fakeApi(null);
  await render(React.createElement(AgentProfilePane, { sessionId: 'sess_home_lead', active: true, api, models }));
  await settle();
  const profile = document.querySelector('.agent-profile');
  assert.match(profile.querySelector('.agent-profile-name').textContent, /Mixy/);
  const name = profile.querySelector('input[name="agent-name"]');
  assert.equal(name.value, 'Mixy', 'the default name, editable');
  assert.equal(profile.querySelector('[role="radiogroup"][aria-label="Avatar"]'), null, 'the face editor is folded');
  await openLook();
  assert.ok(profile.querySelector('[role="radiogroup"][aria-label="Avatar"]'), 'the face editor');
  assert.ok(profile.querySelector('.agent-profile-face .agent-contact-badge'), 'the star stays');
  const body = profile.querySelector('textarea[aria-label="How it works"]');
  assert.equal(body.value, '일정을 먼저 챙깁니다.', 'prefilled with effective MIXY.md text');
  assert.equal(body.placeholder, 'Write how the representative bot works.');
  assert.deepEqual(actionsOf('How it works'), ['Load file'], 'no Reset to default before a user override exists');
  assert.equal(button('Turn off'), undefined, 'never switched off');
  assert.equal(button('Delete'), undefined, 'never deleted');
  assert.equal(document.querySelector('.agent-profile-actions'), null, 'no button footer');
  const persona = profile.querySelector('textarea[aria-label="Personality"]');
  assert.equal(persona.value, '반말로 답합니다.', 'read from agents/lead/PERSONA.md');

  await type(persona, '존댓말로 답합니다.');
  await type(body, '메일부터 확인합니다.');
  await type(name, 'Navi');
  // Mixy starts on its own look and gets the same full picker.
  const signature = profile.querySelector('[data-signature]');
  assert.equal(signature.textContent, 'Default');
  assert.equal(signature.closest('.agent-avatar-row').querySelector('button'), signature, 'first of the Kind row');
  assert.equal(signature.getAttribute('aria-pressed'), 'true');
  assert.equal(profile.querySelector('.agent-profile-avatar').dataset.look, 'mixy-none-calm');
  // On the signature look: accessory and colour dress it and keep the species.
  assert.equal(profile.querySelector('[data-expression]'), null);
  await act(async () => document.querySelector('[data-accessory="scarf"]').click());
  await act(async () => document.querySelector('[data-color="#5b9bff"]').click());
  assert.equal(profile.querySelector('.agent-profile-avatar').dataset.look, 'mixy-scarf-calm');
  assert.equal(profile.querySelector('.agent-profile-avatar').dataset.color, '#5b9bff');
  assert.equal(signature.getAttribute('aria-pressed'), 'true');
  assert.equal(profile.querySelector('[data-accessory="scarf"]').getAttribute('aria-pressed'), 'true');
  assert.equal(profile.querySelector('button[data-color="#5b9bff"]').getAttribute('aria-pressed'), 'true');
  await act(async () => document.querySelector('[data-species="corgi"]').click());
  assert.equal(profile.querySelector('[data-expression]'), null, 'no expression row for a dog either');
  assert.equal(profile.querySelector('.agent-profile-avatar').dataset.look, 'corgi-scarf-calm');
  await act(async () => document.querySelector('[data-accessory="beanie"]').click());
  await act(async () => document.querySelector('[data-color="#f2c94c"]').click());
  assert.equal(signature.getAttribute('aria-pressed'), 'false');
  assert.equal(profile.querySelector('.agent-profile-avatar').dataset.look, 'corgi-beanie-calm');
  assert.ok(profile.querySelector('.agent-profile-face .agent-contact-badge'), 'the star stays on any look');
  await pickModel('Second model');
  await act(async () =>
    profile.querySelector('form').dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
  );
  await settle();
  // Mixy's own route first — never the Lead's Main route — then its thread.
  const own = calls.filter(([name]) => name === 'setAgentRoute');
  assert.equal(own.length, 1);
  assert.equal(own[0][1], 'lead');
  assert.equal(own[0][2].model, 'second-model');
  const routes = calls.filter(([name]) => name === 'setModelRoute');
  assert.equal(routes.length, 1, 'the Lead Main route is never written');
  assert.equal(routes[0][2], 'sess_home_lead', 'only its own thread');
  assert.ok(calls.some(([name, text]) => name === 'saveLeadPersona' && text === '존댓말로 답합니다.'));
  assert.ok(calls.some(([name, text]) => name === 'saveLeadAgentBody' && text === '메일부터 확인합니다.'));
  const identity = calls.find(([call]) => call === 'saveLeadIdentity');
  assert.equal(identity[1].name, 'Navi', 'agents/lead/agent.json name');
  assert.deepEqual(identity[1].avatar, {
    kind: 'mascot',
    species: 'corgi',
    accessory: 'beanie',
    expression: 'calm',
    color: '#f2c94c',
  });
  // Every surface follows the new name; the AGENT.md placeholder stays generic and omits the old empty hint.
  await settle();
  assert.equal(
    document.querySelector('textarea[aria-label="How it works"]').placeholder,
    'Write how the representative bot works.'
  );
  assert.ok(!calls.some(([call]) => call === 'saveAgentDefinition'), 'Mixy has no agent definition to write');
});

test('Mixy publishes only 대화 초기화: asked first, refused while replying, then reset on the host', async (t) => {
  const render = harness(t);
  const { api } = fakeApi(null);
  const resets = [];
  api.resetAgentHome = async (agentId) => {
    resets.push(agentId);
    return { sessionId: 'sess_home_lead', archivedSessionId: 'sess_old' };
  };
  const answers = [false, true];
  const asked = [];
  let actions = ['unset'];
  const Probe = () => {
    actions = useDockPanelActions('leaf-2');
    return null;
  };
  await render(
    React.createElement(
      React.Fragment,
      null,
      React.createElement(Probe),
      React.createElement(AgentProfilePane, {
        sessionId: 'sess_home_lead',
        active: true,
        api,
        models,
        leafId: 'leaf-2',
        confirm: (message) => {
          asked.push(message);
          return answers.shift();
        },
      })
    )
  );
  await settle();
  assert.deepEqual(
    actions.map((action) => action.label),
    ['Reset conversation']
  );
  const select = async () => {
    await act(async () => actions[0].onSelect());
    await settle();
  };
  await select();
  assert.deepEqual(resets, [], 'a declined confirm resets nothing');
  assert.match(asked[0], /memory, routines and settings stay/);
  await select();
  assert.deepEqual(resets, ['lead']);
});

test('resetConversation is refused while the chat replies: no question, no reset', async () => {
  const asked = [];
  let called = 0;
  const done = await resetConversation(
    { confirm: (message) => asked.push(message) },
    { scope: 's', running: true, reset: async () => called++ }
  );
  assert.equal(done, false);
  assert.deepEqual(asked, []);
  assert.equal(called, 0);
});
