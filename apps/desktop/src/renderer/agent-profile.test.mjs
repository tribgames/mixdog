// The agent panel: 프로필 · 루틴 tabs, the profile's inline edit (face,
// persona, model) saved through the existing paths, Mixy's name and face
// (agents/lead/agent.json), "대화 새로 시작" behind a confirmation, and the contact row's menu.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  AgentProfileForm,
  AgentProfilePane,
  WATCHER,
  button,
  commitProfileContext,
  contextModel,
  contextRoute,
  dom,
  fakeApi,
  harness,
  lookToggle,
  models,
  openCatalog,
  openLook,
  openProfileContext,
  pickModel,
  settle,
  toolModulesSource,
  type,
} from './agent-profile-fixtures.mjs';
import { publishAgentModeSessions } from './agent-chat-mode.ts';
import { announceSetupChange } from './setup-change-refresh.ts';
import { hasUnsentInput } from './unsent-input.ts';

test.after(() => dom.window.close());

test('the profile shows its hero and a folded Appearance section; Save and Cancel appear only once changed', async (t) => {
  const render = harness(t);
  const { api } = fakeApi(WATCHER);
  await render(
    React.createElement(AgentProfilePane, { sessionId: 'sess_home_github-watcher', active: true, api, models })
  );
  await settle();
  const hero = document.querySelector('.agent-profile-hero');
  assert.match(hero.textContent, /GitHub 감시/);
  assert.match(hero.textContent, /새 이슈를 요약합니다/);
  assert.equal(document.querySelector('.agent-profile-footer'), null, 'no Save or Cancel before a change');
  // 외형 sits under the hero, folded by default, and opens and closes in place.
  assert.equal(lookToggle().textContent, 'Appearance');
  assert.equal(lookToggle().getAttribute('aria-expanded'), 'false');
  assert.equal(document.querySelector('.agent-profile-face-editor'), null, 'collapsed: no rows');
  assert.equal(
    hero.compareDocumentPosition(lookToggle()) & document.defaultView.Node.DOCUMENT_POSITION_FOLLOWING,
    document.defaultView.Node.DOCUMENT_POSITION_FOLLOWING,
    'right after the hero'
  );
  assert.ok(
    lookToggle().compareDocumentPosition(document.querySelector('input[name="agent-name"]')) &
      document.defaultView.Node.DOCUMENT_POSITION_FOLLOWING,
    'above the basic fields'
  );
  await openLook();
  assert.equal(lookToggle().getAttribute('aria-expanded'), 'true');
  assert.ok(document.querySelector('.agent-profile-face-editor [data-species]'), 'expanded: the rows');
  await openLook();
  assert.equal(document.querySelector('.agent-profile-face-editor'), null, 'folds again');
  await openLook();

  await act(async () => document.querySelector('[data-color="#f2c94c"]').click());
  assert.ok(document.querySelector('.agent-profile-footer'), 'a change shows Save and Cancel');
  assert.equal(
    document.querySelector('.agent-profile-footer-note').textContent,
    'Applies from the next message.',
    'the bar says when the change takes effect'
  );
  await act(async () => button('Cancel').click());
  assert.equal(document.querySelector('.agent-profile-footer'), null, 'Cancel puts the stored profile back');
});

test('a changed profile holds a reload until it is saved or cancelled', async (t) => {
  const render = harness(t);
  const { api } = fakeApi(WATCHER);
  await render(
    React.createElement(AgentProfilePane, { sessionId: 'sess_home_github-watcher', active: true, api, models })
  );
  await settle();
  await openLook();
  assert.equal(hasUnsentInput(), false);
  await act(async () => document.querySelector('[data-color="#f2c94c"]').click());
  assert.equal(hasUnsentInput(), true);
  await act(async () => button('Cancel').click());
  assert.equal(hasUnsentInput(), false);
});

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
  await type(document.querySelector('textarea[aria-label="PERSONA.md"]'), '반말로 친근하게');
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

for (const fallback of [false, true]) {
  const label = fallback ? 'fallback' : 'primary';
  const chain = (route) => (fallback ? { ...WATCHER.route, fallbacks: [route] } : route);
  const editedRoute = (route) => (fallback ? route.fallbacks[0] : route);

  test(`a ${label} context-only profile edit enables Apply and saves the selected percentage`, async (t) => {
    const render = harness(t);
    const id = `context-percent-${label}`;
    const definition = { ...WATCHER, id, route: chain(contextRoute) };
    const { api, calls } = fakeApi(definition);
    const invoke = api.invokeCapability;
    api.invokeCapability = async (request) => {
      if (request.capability === 'saveAgentDefinition') definition.route = structuredClone(request.args[0].route);
      return invoke(request);
    };
    await render(
      React.createElement(AgentProfilePane, {
        sessionId: `sess_home_${id}`,
        active: true,
        api,
        models: [...models, contextModel],
      })
    );
    await settle();
    assert.equal(document.querySelector('.agent-profile-footer'), null);
    await openProfileContext(fallback);
    const slider = document.querySelector('input[type="range"][aria-label="Context"]');
    assert.ok(slider);
    await commitProfileContext(slider, 100);
    const apply = document.querySelector('.agent-profile-footer button[type="submit"]');
    assert.ok(apply, 'the context-only change is dirty');
    assert.equal(apply.disabled, false);
    await commitProfileContext(slider, 30);
    assert.equal(document.querySelector('.agent-profile-footer'), null, 'returning to the saved context is clean');
    await commitProfileContext(slider, 100);
    await act(async () => button('Cancel').click());
    assert.equal(document.querySelector('.agent-profile-footer'), null, 'Cancel restores the saved context');
    assert.equal(Number(slider.value), 30);
    await commitProfileContext(slider, 100);
    await act(async () => document.querySelector('.agent-profile-footer button[type="submit"]').click());
    await settle();
    const saved = calls.find(([capability]) => capability === 'saveAgentDefinition');
    assert.ok(saved);
    assert.equal(editedRoute(saved[1].route).contextPercent, 100);
    assert.deepEqual(editedRoute(saved[1].route).modelParameters, contextRoute.modelParameters);
    assert.deepEqual(calls.find(([name]) => name === 'setModelRoute').slice(1), [saved[1].route, `sess_home_${id}`]);
    assert.equal(document.querySelector('.agent-profile-footer'), null, 'the saved profile reloads clean');
    await openProfileContext(fallback);
    assert.equal(Number(document.querySelector('input[type="range"][aria-label="Context"]').value), 100);
  });

  for (const [kind, selection, sliderPercent, displayedTokens] of [
    ['percentage', { contextPercent: 80 }, 80, 800],
    ['exact', { contextPercent: 80, contextTokens: 750_000 }, 75, 750],
  ]) {
    test(`the profile loads the saved ${label} ${kind} context instead of the catalog default`, async (t) => {
      const render = harness(t);
      const id = `context-load-${label}-${kind}`;
      const { api } = fakeApi({
        ...WATCHER,
        id,
        route: chain({ ...contextRoute, ...selection }),
      });
      await render(
        React.createElement(AgentProfilePane, {
          sessionId: `sess_home_${id}`,
          active: true,
          api,
          models: [...models, contextModel],
        })
      );
      await settle();
      await openProfileContext(fallback);
      const slider = document.querySelector('input[type="range"][aria-label="Context"]');
      assert.equal(Number(slider.value), sliderPercent);
      assert.ok(document.querySelector('.route-context-head').textContent.includes(String(displayedTokens)));
      assert.equal(document.querySelector('.agent-profile-footer'), null, 'loading does not dirty the profile');
    });
  }

  test(`a ${label} exact-token edit is dirty even when its rounded percentage stays the same`, async (t) => {
    const render = harness(t);
    const changes = [];
    await render(
      React.createElement(AgentProfileForm, {
        agentId: `context-tokens-${label}`,
        profile: {
          ...WATCHER,
          route: chain({ ...contextRoute, contextPercent: 80, contextTokens: 750_000 }),
        },
        models: [...models, contextModel],
        busy: false,
        error: '',
        onSave: (next) => changes.push(next),
      })
    );
    await openProfileContext(fallback);
    await act(async () => document.querySelector('button[aria-label="Edit context size"]').click());
    const input = document.querySelector('input[aria-label="Context size"]');
    await type(input, '790');
    await act(async () =>
      input.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    );
    const apply = document.querySelector('.agent-profile-footer button[type="submit"]');
    assert.ok(apply, 'the exact-token-only change is dirty');
    await act(async () => apply.click());
    assert.equal(changes.length, 1);
    assert.equal(editedRoute(changes[0].route).contextPercent, 80);
    assert.equal(editedRoute(changes[0].route).contextTokens, 790_000);
  });
}

test('사용할 커넥터 lists every installed connector with an on/off switch that saves at once', async (t) => {
  const render = harness(t);
  const { api, calls } = fakeApi(WATCHER);
  let rows = [
    { id: 'github', enabled: true },
    { id: 'notion', enabled: true },
  ];
  const base = api.invokeCapability;
  api.invokeCapability = async (request) => {
    if (request.capability === 'getAgentConnectors') return { value: rows };
    if (request.capability === 'setAgentConnectorEnabled') {
      calls.push([request.capability, ...request.args]);
      const [, id, enabled] = request.args;
      rows = rows.map((row) => (row.id === id ? { ...row, enabled } : row));
      return { value: rows };
    }
    return base(request);
  };
  await render(
    React.createElement(AgentProfilePane, { sessionId: 'sess_home_github-watcher', active: true, api, models })
  );
  await settle();
  const list = document.querySelector('[data-connector-switches="agent"]');
  assert.ok(list);
  assert.match(document.querySelector('.agent-profile-connectors').textContent, /Connectors/);
  const inputs = [...list.querySelectorAll('input[type="checkbox"]')];
  assert.equal(inputs.length, 2);
  assert.deepEqual(
    inputs.map((input) => input.checked),
    [true, true],
    'new connectors show on'
  );
  await act(async () => inputs[1].click());
  await settle();
  assert.deepEqual(calls.at(-1), ['setAgentConnectorEnabled', 'github-watcher', 'notion', false]);
  assert.equal(list.querySelectorAll('input[type="checkbox"]')[1].checked, false);
  assert.equal(
    calls.some(([capability]) => capability === 'setAgentConnectorToolPermission'),
    false,
    'no per-tool asks'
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
  const persona = () => document.querySelector('textarea[aria-label="PERSONA.md"]');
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
  const persona = () => document.querySelector('textarea[aria-label="PERSONA.md"]');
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

test('edits taken back by hand: the next change loads the bot and ends the notice', async (t) => {
  const render = harness(t);
  const definition = { ...WATCHER, id: 'taken-back', revision: 'rev-1' };
  const { api } = fakeApi(definition);
  await render(React.createElement(AgentProfilePane, { sessionId: 'sess_home_taken-back', active: true, api, models }));
  await settle();
  const changedElsewhere = async (next) => {
    Object.assign(definition, next);
    await act(async () => announceSetupChange('settings_changed'));
    await settle();
  };
  const persona = () => document.querySelector('textarea[aria-label="PERSONA.md"]');
  await type(persona(), 'My edit');
  await changedElsewhere({ name: 'Theirs', revision: 'rev-2' });
  assert.ok(document.querySelector('.changed-elsewhere'));
  await type(persona(), '');
  await changedElsewhere({ name: 'Theirs again', revision: 'rev-3' });
  assert.equal(document.querySelector('input[name="agent-name"]').value, 'Theirs again');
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
  const persona = () => document.querySelector('textarea[aria-label="PERSONA.md"]');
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
  const persona = () => document.querySelector('textarea[aria-label="PERSONA.md"]');
  await type(persona(), 'My edit');
  t.after(() => publishAgentModeSessions([]));
  await act(async () => publishAgentModeSessions([{ id: 'sess_home_deleted-elsewhere', agentDeleted: true }]));
  assert.equal(persona()?.value, 'My edit');
  assert.equal(document.querySelector('.changed-elsewhere').textContent, 'This bot was deleted.');
  assert.equal(button('Apply').disabled, true);
});

test('the bot profile model picker names a custom provider by its setup name, like the composer picker', async (t) => {
  const render = harness(t);
  const providerId = 'custom-a367f0c2-1111-4222-8333-944455556666';
  const custom = { provider: providerId, model: 'fake-1', display: 'fake-1', effortOptions: [] };
  const { api: base } = fakeApi({ ...WATCHER, route: { provider: providerId, model: 'fake-1' } });
  // The provider setup reaches the renderer as the pushed `providerSetup` section, not a capability read.
  const core = toolModulesSource();
  core.publishSection('providerSetup', {
    api: [{ id: providerId, name: 'Fake', custom: true, auth: 'none', enabled: true }],
  });
  const api = { ...base, sections: core.sections, listProviderModels: async () => [custom] };
  await render(React.createElement(AgentProfilePane, { sessionId: 'sess_home_github-watcher', active: true, api }));
  await settle();
  await settle();
  await act(async () => document.querySelector('.agent-profile .model-trigger').click());
  await act(async () => new Promise((resolve) => dom.window.requestAnimationFrame(resolve)));
  await act(async () => document.querySelector('.route-sheet .route-sheet-row').click());
  const catalog = openCatalog().textContent;
  assert.match(catalog, /fake-1/, 'the catalog lists the custom model');
  assert.match(catalog, /Fake/);
  assert.doesNotMatch(catalog, /custom-a367/, 'never the generated provider id');
});

test('the bot profile model picker gains an ACP agent’s models once the core reports the agent ready', async (t) => {
  const render = harness(t);
  const agentModel = {
    provider: 'acp-antigravity',
    model: 'gemini-3.8-flash',
    display: 'Antigravity ACP · Gemini 3.8 Flash',
    runner: 'acp',
    agent: 'antigravity',
    effortOptions: [],
  };
  const antigravity = (state, agentModels) => ({
    acpAgents: {
      enabled: true,
      agents: [
        {
          id: 'antigravity',
          label: 'Antigravity',
          provider: 'acp-antigravity',
          state,
          models: agentModels,
          contextWindows: { 'gemini-3.8-flash': 1_000_000, 'gpt-oss-120b': 131_072 },
        },
      ],
    },
  });
  const core = toolModulesSource();
  core.publishSection('providerSetup', { api: [{ id: 'openai', name: 'OpenAI', authenticated: true }] });
  core.publish(antigravity('signedOut', []));
  // The core lists an agent's models only while it can run them.
  let catalog = [models[0]];
  let reads = 0;
  const { api: base } = fakeApi(WATCHER);
  const listProviderModels = async () => {
    reads += 1;
    return catalog;
  };
  const api = { ...base, sections: core.sections, listProviderModels };
  await render(React.createElement(AgentProfilePane, { sessionId: 'sess_home_github-watcher', active: true, api }));
  await settle();
  await settle();
  const trigger = () => document.querySelector('.agent-profile .model-trigger');
  const listed = async () => {
    await act(async () => trigger().click());
    await act(async () => new Promise((resolve) => dom.window.requestAnimationFrame(resolve)));
    await act(async () => document.querySelector('.route-sheet .route-sheet-row').click());
    const text = openCatalog().textContent;
    if (trigger().getAttribute('aria-expanded') === 'true') await act(async () => trigger().click());
    return text;
  };
  const before = await listed();
  assert.match(before, /Test model/);
  assert.doesNotMatch(before, /Gemini 3\.8 Flash/);

  catalog = [models[0], agentModel];
  await act(async () => core.publish(antigravity('ready', [{ id: 'gemini-3.8-flash', name: 'Gemini 3.8 Flash' }])));
  await settle();
  await settle();
  assert.match(await listed(), /Gemini 3\.8 Flash/, 'the agent’s models join the list without a reload');

  // Another module's change republishes the settings value, the same agents rebuilt in another key order.
  const readsBefore = reads;
  await act(async () =>
    core.publish({
      git: { enabled: true },
      acpAgents: {
        agents: [
          {
            contextWindows: { 'gpt-oss-120b': 131_072, 'gemini-3.8-flash': 1_000_000 },
            models: [{ name: 'Gemini 3.8 Flash', id: 'gemini-3.8-flash' }],
            state: 'ready',
            provider: 'acp-antigravity',
            label: 'Antigravity',
            id: 'antigravity',
          },
        ],
        enabled: true,
      },
    })
  );
  await settle();
  await settle();
  assert.match(await listed(), /Gemini 3\.8 Flash/);
  assert.equal(reads, readsBefore, 'the same agents in another key order read no models again');
});

test('the profile model row opens the shared picker as a dropdown under its chip; the pick lands in that entry', async (t) => {
  const render = harness(t);
  const tuned = models.map((entry) => ({
    ...entry,
    effortOptions: ['low', 'high'].map((value) => ({ value, label: value })),
  }));
  const { api, calls } = fakeApi(WATCHER);
  await render(
    React.createElement(
      'div',
      { className: 'workbench-side-panel' },
      React.createElement(AgentProfilePane, { sessionId: 'sess_home_github-watcher', active: true, api, models: tuned })
    )
  );
  await settle();
  const chip = document.querySelector('.agent-profile .route-chain-row .model-trigger');
  const rect = { left: 600, right: 860, top: 300, bottom: 332, width: 260, height: 32, x: 600, y: 300 };
  chip.getBoundingClientRect = () => rect;
  // A side panel just wider than the chip: no pane has the room beside the sheet.
  const panelRect = { left: 580, right: 880, top: 0, bottom: 768, width: 300, height: 768, x: 580, y: 0 };
  chip.closest('.workbench-side-panel').getBoundingClientRect = () => panelRect;
  const open = async () => {
    if (chip.getAttribute('aria-expanded') !== 'true') await act(async () => chip.click());
    await act(async () => new Promise((resolve) => dom.window.requestAnimationFrame(resolve)));
    return document.querySelector('.route-sheet');
  };
  const sheetRow = (label) =>
    [...document.querySelectorAll('.route-sheet .route-sheet-row')].find((node) => node.textContent.startsWith(label));
  const assertUnderChip = (sheet) => {
    assert.ok(sheet.hasAttribute('data-dropdown'), 'the composer picker in its dropdown layout');
    assert.equal(sheet.dataset.placement, 'below');
    assert.equal(parseFloat(sheet.style.left), rect.left, 'left edge on the chip');
    assert.equal(parseFloat(sheet.style.width), rect.width, 'the chip row width');
    assert.ok(parseFloat(sheet.style.top) >= rect.bottom, 'directly under the chip');
  };

  let sheet = await open();
  assertUnderChip(sheet);
  assert.equal(chip.style.width, '', 'the chip keeps its width (no pill morph)');
  await act(async () => sheetRow('Model').click());
  sheet = document.querySelector('.route-sheet');
  assert.ok(sheet.hasAttribute('data-drilled'), 'the catalog opens inside the same box');
  assertUnderChip(sheet);
  assert.equal(document.querySelector('.route-sheet-flyout'), null, 'no flyout beside it');
  assert.ok(sheet.querySelector('input'), 'the shared catalog with its search field');
  const second = [...sheet.querySelectorAll('button')].find((node) => node.textContent.includes('Second model'));
  await act(async () => second.click());

  sheet = await open();
  await act(async () => sheetRow('Reasoning effort').click());
  sheet = document.querySelector('.route-sheet');
  assertUnderChip(sheet);
  const high = [...sheet.querySelectorAll('[role="menuitemradio"]')].find((node) => node.textContent === 'high');
  await act(async () => high.click());

  await act(async () =>
    document
      .querySelector('.agent-profile-form')
      .dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
  );
  await settle();
  const save = calls.find(([capability]) => capability === 'saveAgentDefinition');
  assert.equal(save[1].route.provider, 'anthropic');
  assert.equal(save[1].route.model, 'second-model');
  assert.equal(save[1].route.effort, 'high');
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
