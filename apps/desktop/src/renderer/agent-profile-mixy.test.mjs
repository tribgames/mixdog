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

test("Mixy's Reset to default puts the shipped rules in the draft and Apply saves them", async (t) => {
  const render = harness(t);
  const DEFAULT_BODY = '- Default Mixy rule.';
  let currentBody = DEFAULT_BODY;
  const { api, calls } = fakeApi(null);
  const base = api.invokeCapability;
  api.invokeCapability = async (request) => {
    const { capability, args } = request;
    if (capability === 'getLeadAgentBody') {
      calls.push([capability]);
      return { value: currentBody };
    }
    if (capability === 'getInstructionFile' && args[0] === 'role' && args[1] === 'mixy') {
      calls.push([capability, ...args]);
      return {
        value: { group: 'role', id: 'mixy', body: currentBody, defaultBody: DEFAULT_BODY, revision: 'mixy-rev' },
      };
    }
    if (capability === 'saveLeadAgentBody') {
      calls.push([capability, ...args]);
      currentBody = String(args[0] ?? '').trim() || DEFAULT_BODY;
      return { value: currentBody };
    }
    return base(request);
  };
  const announced = [];
  const onSetupChanged = (event) => announced.push(event.detail.action);
  window.addEventListener('mixdog:setup-changed', onSetupChanged);
  t.after(() => window.removeEventListener('mixdog:setup-changed', onSetupChanged));

  await render(React.createElement(AgentProfilePane, { sessionId: 'sess_home_lead', active: true, api, models }));
  await settle();
  const body = () => document.querySelector('textarea[aria-label="How it works"]');
  const submit = () =>
    act(async () =>
      document
        .querySelector('.agent-profile-form')
        .dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
    );

  assert.equal(body().value, DEFAULT_BODY);
  assert.deepEqual(actionsOf('How it works'), ['Load file'], 'the default text needs no reset');
  await type(body(), '- Custom rule.');
  await submit();
  await settle();
  assert.equal(body().value, '- Custom rule.');
  assert.deepEqual(actionsOf('How it works'), ['Reset to default', 'Load file']);
  assert.deepEqual(actionsOf('Personality'), ['Load file']);
  assert.deepEqual(announced, ['settings_changed']);

  // Reset only stages the default: nothing is written until Apply, and other unsaved edits stay.
  const saves = () => calls.filter(([name]) => name === 'saveLeadAgentBody').length;
  const before = saves();
  await type(document.querySelector('textarea[aria-label="Personality"]'), 'Warm.');
  await act(async () => button('Reset to default').click());
  assert.equal(body().value, DEFAULT_BODY);
  assert.equal(document.querySelector('textarea[aria-label="Personality"]').value, 'Warm.');
  assert.equal(saves(), before);
  assert.ok(!calls.some(([name]) => name === 'resetInstructionFile'));
  assert.deepEqual(actionsOf('How it works'), ['Load file']);
  await submit();
  await settle();
  assert.deepEqual(calls.filter(([name]) => name === 'saveLeadAgentBody').at(-1), ['saveLeadAgentBody', DEFAULT_BODY]);
  assert.equal(body().value, DEFAULT_BODY);

  // Saving an empty body restores the default through saveLeadAgentBody.
  await type(body(), '- Temporary.');
  await submit();
  await settle();
  await type(body(), '');
  await submit();
  await settle();
  assert.deepEqual(calls.filter(([name]) => name === 'saveLeadAgentBody').at(-1), ['saveLeadAgentBody', '']);
  assert.equal(body().value, DEFAULT_BODY);
  assert.deepEqual(actionsOf('How it works'), ['Load file']);
});

test('Mixy dressed in an accessory and colour is saved as species mixy, not as the first dog', async (t) => {
  const render = harness(t);
  const { api, calls } = fakeApi(null);
  const dressed = { kind: 'mascot', species: 'mixy', accessory: 'scarf', expression: 'calm', color: '#5b9bff' };
  const base = api.invokeCapability;
  api.invokeCapability = async (request) =>
    request.capability === 'getLeadStatus' ? { value: { created: true, name: '', avatar: dressed } } : base(request);
  await render(React.createElement(AgentProfilePane, { sessionId: 'sess_home_lead', active: true, api, models }));
  await settle();
  const profile = document.querySelector('.agent-profile');
  assert.equal(profile.querySelector('.agent-profile-avatar').dataset.look, 'mixy-scarf-calm', 'the saved look loads');
  await openLook();
  assert.equal(profile.querySelector('[data-signature]').getAttribute('aria-pressed'), 'true');
  assert.equal(profile.querySelector('[data-accessory="scarf"]').getAttribute('aria-pressed'), 'true');
  assert.equal(profile.querySelector('button[data-color="#5b9bff"]').getAttribute('aria-pressed'), 'true');
  // Saving a change keeps the species mixy plus the accessory and colour.
  await act(async () => profile.querySelector('[data-accessory="bow"]').click());
  await act(async () =>
    profile.querySelector('form').dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
  );
  await settle();
  const saved = JSON.stringify(calls);
  assert.match(saved, /"species":"mixy"/);
  assert.match(saved, /"accessory":"bow"/);
  assert.match(saved, /"color":"#5b9bff"/);
});

test('기본 keeps the chosen accessory and colour: a scarfed yellow dog becomes the scarfed yellow signature', async (t) => {
  const render = harness(t);
  const { api, calls } = fakeApi(null);
  const dog = { kind: 'mascot', species: 'corgi', accessory: 'scarf', expression: 'calm', color: '#f2c94c' };
  const base = api.invokeCapability;
  api.invokeCapability = async (request) =>
    request.capability === 'getLeadStatus' ? { value: { created: true, name: '', avatar: dog } } : base(request);
  await render(React.createElement(AgentProfilePane, { sessionId: 'sess_home_lead', active: true, api, models }));
  await settle();
  const profile = document.querySelector('.agent-profile');
  assert.equal(profile.querySelector('.agent-profile-avatar').dataset.look, 'corgi-scarf-calm');
  await openLook();
  await act(async () => profile.querySelector('[data-signature]').click());
  const preview = profile.querySelector('.agent-profile-avatar');
  assert.equal(preview.dataset.look, 'mixy-scarf-calm');
  assert.equal(preview.dataset.color, '#f2c94c');
  assert.equal(profile.querySelector('[data-signature]').getAttribute('aria-pressed'), 'true');
  assert.equal(profile.querySelector('[data-accessory="scarf"]').getAttribute('aria-pressed'), 'true');
  assert.equal(profile.querySelector('button[data-color="#f2c94c"]').getAttribute('aria-pressed'), 'true');
  await act(async () =>
    profile.querySelector('form').dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
  );
  await settle();
  assert.deepEqual(calls.find(([call]) => call === 'saveLeadIdentity')[1].avatar, {
    kind: 'mascot',
    species: 'mixy',
    accessory: 'scarf',
    expression: 'calm',
    color: '#f2c94c',
  });
});

for (const [removed, expected] of [
  ['typing', { kind: 'custom', states: { idle: 'avatar-0123456789ab.png' } }],
  ['idle', { kind: 'mascot', species: 'labrador', accessory: 'collar', expression: 'calm', color: '#5b9bff' }],
]) {
  test(`removing the ${removed} image persists through the save path`, async (t) => {
    const render = harness(t);
    const { api, calls } = fakeApi(null);
    const custom = { kind: 'custom', states: { idle: 'avatar-0123456789ab.png', typing: 'typing-0123456789ab.png' } };
    const base = api.invokeCapability;
    api.invokeCapability = async (request) =>
      request.capability === 'getLeadStatus' ? { value: { created: true, name: '', avatar: custom } } : base(request);
    await render(React.createElement(AgentProfilePane, { sessionId: 'sess_home_lead', active: true, api, models }));
    await settle();
    const profile = document.querySelector('.agent-profile');
    await openLook();
    const imageMode = [...profile.querySelectorAll('[role="radiogroup"][aria-label="Avatar"] > button')][1];
    assert.equal(imageMode.getAttribute('aria-checked'), 'true');
    const remove = [...profile.querySelectorAll(`.agent-avatar-state[data-state="${removed}"] button`)].find(
      (button) => button.textContent === 'Remove'
    );
    await act(async () => remove.click());
    if (removed === 'idle') assert.equal(imageMode.getAttribute('aria-checked'), 'false', 'back to 마스코트');
    await act(async () =>
      profile.querySelector('form').dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
    );
    await settle();
    assert.deepEqual(calls.find(([call]) => call === 'saveLeadIdentity')[1].avatar, expected);
  });
}

test('기본 Mixy 모습 takes Mixy back to its own look: saved as no avatar', async (t) => {
  const render = harness(t);
  const { api, calls } = fakeApi(null);
  const corgi = { kind: 'mascot', species: 'corgi', accessory: 'none', expression: 'calm', color: '#e6e6e6' };
  const base = api.invokeCapability;
  api.invokeCapability = async (request) =>
    request.capability === 'getLeadStatus' ? { value: { created: true, name: '', avatar: corgi } } : base(request);
  await render(React.createElement(AgentProfilePane, { sessionId: 'sess_home_lead', active: true, api, models }));
  await settle();
  const profile = document.querySelector('.agent-profile');
  assert.equal(profile.querySelector('.agent-profile-avatar').dataset.look, 'corgi-none-calm', 'its saved pick shows');
  await openLook();
  assert.equal(profile.querySelector('[data-signature]').getAttribute('aria-pressed'), 'false');
  await act(async () => profile.querySelector('[data-signature]').click());
  assert.equal(profile.querySelector('.agent-profile-avatar').dataset.look, 'mixy-none-calm');
  await act(async () =>
    profile.querySelector('form').dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
  );
  await settle();
  assert.equal(calls.find(([call]) => call === 'saveLeadIdentity')[1].avatar, null);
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
