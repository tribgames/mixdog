import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

// React DOM detects input-event support at import time; initialize the DOM first.
const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement'],
});
const { createRoot } = await import('react-dom/client');
const { AgentEditorDialog, RouteEditorDialog, WorkflowEditorDialog, agentBodyFromBrief } = await import(
  './workflow-dialogs.tsx'
);
const { agentRouteSummary } = await import('./workflows-agent-rows.tsx');
const { requiredModelSelection } = await import('../main/ipc-validation.ts');
test.after(() => dom.window.close());

test('the default AGENT.md of a new agent is conversational, not a worker contract', () => {
  const body = agentBodyFromBrief(' GitHub 감시 ', ' 새 이슈를 요약합니다 ');
  assert.match(body, /^# GitHub 감시\n\n새 이슈를 요약합니다\n\n/);
  assert.match(body, /natural, friendly conversation, in the language they write in/);
  assert.doesNotMatch(body, /English|Status|preamble|report/i);
  assert.match(agentBodyFromBrief('Bench', ''), /^# Bench\n\n- Help the user in a natural/);
});

const route = { provider: 'openai', model: 'test-model' };
const models = [
  {
    ...route,
    display: 'Test model',
    effortOptions: [],
  },
];

async function renderWorkerFallbackEditor(t) {
  const render = harness(t);
  const secondary = { provider: 'anthropic', model: 'second', effort: 'low' };
  const saved = [];
  await render(
    React.createElement(RouteEditorDialog, {
      target: {
        id: 'worker',
        label: 'Worker',
        modelKind: 'agent',
        readOnlyDefinition: true,
        route: { ...route, effort: 'high', fallbacks: [secondary] },
      },
      models: [
        ...models,
        { ...secondary, display: 'Second', effortOptions: ['low'] },
        { provider: 'gemini', model: 'third', display: 'Third', effortOptions: [] },
      ],
      busy: false,
      onCancel() {},
      onSave: (value) => saved.push(value),
    })
  );
  return { dialog: document.querySelector('[role="dialog"]'), saved };
}

const UNIQUE = /Each combination of provider and model can appear only once/;
const addFallback = (dialog) =>
  [...dialog.querySelectorAll('button')].find((button) => button.textContent === 'Add fallback model');
const modelField = (dialog, row = 1) =>
  dialog.querySelectorAll('.route-chain-row')[row - 1]?.querySelector('[aria-haspopup="menu"]');

test('fallback rows reorder with tuning and save the reordered chain', async (t) => {
  const { dialog, saved } = await renderWorkerFallbackEditor(t);
  assert.equal(dialog.querySelectorAll('.route-chain-row').length, 2);
  assert.equal(addFallback(dialog).disabled, false);
  assert.doesNotMatch(dialog.textContent, /Try models from top to bottom/);
  assert.doesNotMatch(dialog.textContent, UNIQUE);
  assert.doesNotMatch(dialog.textContent, /No other models are available to add/);
  const handles = dialog.querySelectorAll('[aria-label^="Reorder model"]');
  await act(async () =>
    handles[1].dispatchEvent(
      new dom.window.KeyboardEvent('keydown', {
        key: 'ArrowUp',
        altKey: true,
        bubbles: true,
      })
    )
  );
  await act(async () => dialog.dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true })));
  assert.equal(saved[0].provider, 'anthropic');
  assert.equal(saved[0].effort, 'low');
  assert.equal(saved[0].fallbacks[0].effort, 'high');
});

test('an added empty fallback row blocks saving until it is removed', async (t) => {
  const { dialog } = await renderWorkerFallbackEditor(t);
  await act(async () => addFallback(dialog).click());
  assert.equal(dialog.querySelectorAll('.route-chain-row').length, 3);
  assert.match(dialog.textContent, UNIQUE);
  assert.equal(dialog.querySelector('button[type="submit"]').disabled, true);
  assert.equal(addFallback(dialog).disabled, true);
  await act(async () => dialog.querySelector('[aria-label="Remove model 3"]').click());
  assert.equal(dialog.querySelectorAll('.route-chain-row').length, 2);
  assert.doesNotMatch(dialog.textContent, UNIQUE);
  assert.equal(dialog.querySelector('button[type="submit"]').disabled, false);
});

async function renderLeadEditor(t) {
  const render = harness(t);
  const secondary = { provider: 'anthropic', model: 'second' };
  const effortModel = {
    ...route,
    display: 'Test model',
    effortOptions: [
      { value: 'low', label: 'low' },
      { value: 'high', label: 'high' },
    ],
  };
  const saved = [];
  await render(
    React.createElement(RouteEditorDialog, {
      target: {
        id: 'lead',
        label: 'Lead',
        modelKind: 'main',
        capability: 'setModelRoute',
        readOnlyDefinition: false,
        route: { ...route, effort: 'low', fallbacks: [secondary] },
      },
      models: [
        effortModel,
        { ...secondary, display: 'Second', effortOptions: [] },
        { provider: 'gemini', model: 'other', display: 'Other', effortOptions: [] },
      ],
      busy: false,
      onCancel() {},
      onSave: (value) => saved.push(value),
    })
  );
  return { dialog: document.querySelector('[role="dialog"]'), saved, secondary };
}

test('Lead has the agents fallback section: it renders and saves an edited effort with a valid selection', async (t) => {
  const { dialog, saved, secondary } = await renderLeadEditor(t);
  assert.ok(addFallback(dialog));
  assert.ok(dialog.querySelector('[aria-label="Reorder model 1"]'));
  assert.match(dialog.textContent, /first model is used first/);
  assert.equal(dialog.querySelectorAll('.route-chain-row').length, 2);

  const rowByLabel = (label) =>
    [...document.querySelectorAll('.route-sheet-row')].find((row) => row.textContent.includes(label));
  await act(async () => modelField(dialog).click());
  await act(async () => rowByLabel('Reasoning effort').click());
  const high = [...document.querySelectorAll('[role="menuitemradio"]')].find((item) =>
    item.textContent.includes('high')
  );
  await act(async () => high.click());
  await act(async () => dialog.dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true })));
  assert.equal(saved.length, 1);
  assert.equal(saved[0].effort, 'high');
  assert.deepEqual(saved[0].fallbacks, [secondary]);
  assert.deepEqual(requiredModelSelection(saved[0]), saved[0]);
});

test('removing the last Lead fallback saves an explicit empty list that clears the stored chain', async (t) => {
  const { dialog, saved } = await renderLeadEditor(t);
  await act(async () => dialog.querySelector('[aria-label="Remove model 2"]').click());
  await act(async () => dialog.dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true })));
  assert.deepEqual(saved[0].fallbacks, []);
  assert.deepEqual(requiredModelSelection(saved[0]), saved[0]);
});

function harness(t) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return async (element) => act(async () => root.render(element));
}

const editors = [
  {
    name: 'custom agent',
    component: AgentEditorDialog,
    props: (disabled) => ({
      agent: { id: 'reviewer', name: 'Reviewer', body: 'Review changes.', route, disabled },
      deletable: true,
      onDelete() {},
    }),
  },
  {
    name: 'built-in agent',
    component: RouteEditorDialog,
    props: (disabled) => ({
      target: {
        id: 'reviewer',
        label: 'Reviewer',
        route,
        capability: 'setAgentRoute',
        modelKind: 'agent',
        description: 'Review changes.',
        readOnlyDefinition: true,
        disabled,
      },
    }),
  },
];

test('the agent editor keeps an existing AGENT.md and fills an emptied one from the name and description', async (t) => {
  const render = harness(t);
  const priorFormData = globalThis.FormData;
  globalThis.FormData = dom.window.FormData;
  t.after(() => {
    globalThis.FormData = priorFormData;
  });
  const saved = [];
  const agent = { id: 'reviewer', name: 'Reviewer', description: 'Reviews PRs', body: 'Review changes.', route };
  const submit = async () =>
    act(async () =>
      document
        .querySelector('[role="dialog"]')
        .dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
    );
  await render(
    React.createElement(AgentEditorDialog, {
      agent,
      models: [],
      busy: false,
      onCancel() {},
      onSave: (value) => saved.push(value),
    })
  );
  const body = document.querySelector('textarea[aria-label="How it works"]');
  assert.equal(body.value, 'Review changes.', 'editing shows the real AGENT.md');
  await submit();
  assert.equal(saved[0].body, 'Review changes.');

  const setter = Object.getOwnPropertyDescriptor(dom.window.HTMLTextAreaElement.prototype, 'value').set;
  await act(async () => {
    setter.call(body, '');
    body.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
  });
  await submit();
  assert.equal(saved[1].body, agentBodyFromBrief('Reviewer', 'Reviews PRs'));
  assert.match(saved[1].body, /^# Reviewer\n\nReviews PRs\n\n/);
});

test('the agent editor shows the stored "Read-only" switch and saves what the box says', async (t) => {
  const render = harness(t);
  const priorFormData = globalThis.FormData;
  globalThis.FormData = dom.window.FormData;
  t.after(() => {
    globalThis.FormData = priorFormData;
  });
  const saved = [];
  const submit = async () =>
    act(async () =>
      document
        .querySelector('[role="dialog"]')
        .dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }))
    );
  const box = () => document.querySelector('input[name="agent-no-file-edits"]');
  for (const [agent, stored] of [
    [{ id: 'reviewer', name: 'Reviewer', body: 'Review.', route, noFileEdits: true }, true],
    [{ id: 'worker', name: 'Worker', body: 'Work.', route }, false],
  ]) {
    await render(
      React.createElement(AgentEditorDialog, {
        agent,
        models: [],
        busy: false,
        onCancel() {},
        onSave: (value) => saved.push(value),
      })
    );
    assert.equal(box().checked, stored, agent.id);
    await submit();
    assert.equal(saved.at(-1).noFileEdits, stored, `${agent.id} saved as loaded`);
    await act(async () => box().click());
    await submit();
    assert.equal(saved.at(-1).noFileEdits, !stored, `${agent.id} saved as toggled`);
  }
});

test('the agent editor has no avatar section and saves no avatar (agents wear the Lead face)', async (t) => {
  const render = harness(t);
  const priorFormData = globalThis.FormData;
  globalThis.FormData = dom.window.FormData;
  t.after(() => {
    globalThis.FormData = priorFormData;
  });
  const saved = [];
  for (const agent of [
    {
      id: 'reviewer',
      name: 'Reviewer',
      body: 'x',
      route,
      avatar: { kind: 'mascot', species: 'corgi', accessory: 'none', expression: 'calm', color: '#5b9bff' },
    },
    null,
  ]) {
    await render(
      React.createElement(AgentEditorDialog, {
        agent,
        models: [],
        busy: false,
        onCancel() {},
        onSave: (value) => saved.push(value),
      })
    );
    const dialog = document.querySelector('[role="dialog"]');
    assert.equal(dialog.querySelector('.agent-avatar-picker'), null);
    assert.doesNotMatch(dialog.textContent, /Avatar/);
    await act(async () => {
      const name = dialog.querySelector('input[name="agent-name"]');
      Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, 'value').set.call(name, 'N');
      name.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
      dialog.dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true }));
    });
  }
  assert.ok(saved.length >= 1);
  for (const value of saved) assert.equal('avatar' in value, false);
});

test('workflow editor contains only instructions and metadata, not delegation controls', async (t) => {
  const render = harness(t);
  await render(
    React.createElement(WorkflowEditorDialog, {
      pack: null,
      deletable: false,
      busy: false,
      onCancel() {},
      onSave() {},
      onDelete() {},
    })
  );
  const dialog = document.querySelector('[role="dialog"]');
  assert.equal(dialog.querySelector('input[type="checkbox"]'), null);
  assert.doesNotMatch(dialog.textContent, /Allow agents|Use no agents|Whether this workflow can delegate/);
  assert.doesNotMatch(dialog.querySelector('textarea').value, /delegate to agents/);
  assert.match(dialog.querySelector('textarea').value, /reviewed and verified/);
});

test('registration explains why no further provider can be added', async (t) => {
  const render = harness(t);
  await render(
    React.createElement(RouteEditorDialog, {
      target: { id: 'worker', label: 'Worker', modelKind: 'agent', readOnlyDefinition: true, route },
      models,
      busy: false,
      onCancel() {},
      onSave() {},
    })
  );
  const dialog = document.querySelector('[role="dialog"]');
  assert.equal(addFallback(dialog).disabled, true);
  assert.doesNotMatch(dialog.textContent, UNIQUE);
  assert.match(dialog.querySelector('[role="status"]').textContent, /No other models are available to add/);
});

test('a built-in agent edits its own AGENT.md and PERSONA.md and restores both defaults', async (t) => {
  const render = harness(t);
  const files = {
    explorer: {
      id: 'explorer',
      body: 'Edited explorer',
      defaultBody: 'Shipped explorer',
      userOverride: true,
      revision: 'r1',
    },
    'explorer-persona': { id: 'explorer-persona', body: '', defaultBody: '', userOverride: false, revision: 'r2' },
  };
  const reads = [];
  const api = {
    invokeCapability: async ({ capability, args }) => {
      reads.push([capability, args]);
      return { ok: true, value: files[args[1]] };
    },
  };
  const saved = [];
  await render(
    React.createElement(RouteEditorDialog, {
      target: {
        id: 'explore',
        label: 'Explore',
        modelKind: 'agent',
        readOnlyDefinition: true,
        route,
        instructions: { agent: 'explorer', persona: 'explorer-persona' },
      },
      api,
      models,
      busy: false,
      onCancel() {},
      onSave(_nextRoute, edits) {
        saved.push(edits);
      },
    })
  );
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.deepEqual(reads, [
    ['getInstructionFile', ['role', 'explorer']],
    ['getInstructionFile', ['role', 'explorer-persona']],
  ]);
  const dialog = document.querySelector('[role="dialog"]');
  assert.equal(dialog.querySelector('textarea[aria-label="How it works"]').value, 'Edited explorer');
  assert.equal(dialog.querySelector('textarea[aria-label="Personality"]').value, '');
  const reset = [...dialog.querySelectorAll('footer button')].find(
    (button) => button.textContent === 'Reset to default'
  );
  await act(async () => reset.click());
  assert.equal(dialog.querySelector('textarea[aria-label="How it works"]').value, 'Shipped explorer');
  await act(async () => dialog.requestSubmit());
  assert.deepEqual(
    saved[0].map(({ body, loaded }) => [loaded.id, body]),
    [
      ['explorer', 'Shipped explorer'],
      ['explorer-persona', ''],
    ]
  );
});

test('Web Search adds from its own catalog and excludes the occupied provider', async (t) => {
  const render = harness(t);
  await render(
    React.createElement(RouteEditorDialog, {
      target: { id: 'web-search', label: 'Web Search', modelKind: 'webSearch', readOnlyDefinition: true, route },
      models: [...models, { provider: 'gemini', model: 'search-second', display: 'Search second', effortOptions: [] }],
      busy: false,
      onCancel() {},
      onSave() {},
    })
  );
  const dialog = document.querySelector('[role="dialog"]');
  await act(async () => addFallback(dialog).click());
  assert.match(dialog.textContent, UNIQUE);
  await act(async () => modelField(dialog, 2).click());
  await act(async () => new Promise((resolve) => dom.window.requestAnimationFrame(resolve)));
  const sheet = document.querySelector('.route-sheet');
  assert.ok(sheet, 'uses the existing model picker');
  await act(async () => sheet.querySelector('.route-sheet-row').click());
  // A chain row's picker drops down; in a dialog the catalog flies out beside it.
  assert.equal(document.querySelector('.route-sheet[data-drilled]'), null);
  const catalog = document.querySelector('.route-sheet-flyout--model:not([hidden])');
  assert.ok(catalog);
  assert.match(catalog.textContent, /Search second/);
  assert.doesNotMatch(catalog.textContent, /Test model/);
});

test('a custom provider in a route chain picker shows its registered name, not its generated id', async (t) => {
  const render = harness(t);
  dom.window.HTMLElement.prototype.scrollIntoView = () => {};
  const custom = 'custom-c07a1b4c-4df1-4f8a-9c10-2e5b8d9f0117';
  await render(
    React.createElement(RouteEditorDialog, {
      target: {
        id: 'worker',
        label: 'Worker',
        modelKind: 'agent',
        readOnlyDefinition: true,
        route: { provider: custom, model: 'gw-model' },
      },
      models: [{ provider: custom, model: 'gw-model', display: 'Gateway model', effortOptions: [] }],
      providerNames: { [custom]: 'Team Gateway' },
      busy: false,
      onCancel() {},
      onSave() {},
    })
  );
  const dialog = document.querySelector('[role="dialog"]');
  await act(async () => modelField(dialog).click());
  await act(async () => new Promise((resolve) => dom.window.requestAnimationFrame(resolve)));
  const sheet = document.querySelector('.route-sheet');
  await act(async () => sheet.querySelector('.route-sheet-row').click());
  const catalog = document.querySelector('.route-sheet-flyout--model:not([hidden])');
  assert.match(catalog.textContent, /Team Gateway/);
  assert.doesNotMatch(catalog.textContent, /custom-c07a1b4c/);
});

for (const editor of editors) {
  test(`${editor.name} with no model waits for one before switching on or saving`, async (t) => {
    const render = harness(t);
    const toggles = [];
    const base = editor.props(true);
    const props = {
      ...base,
      ...(base.agent ? { agent: { ...base.agent, route: {} } } : { target: { ...base.target, route: {} } }),
      models,
      busy: false,
      onCancel() {},
      onSave() {},
      onToggle(enabled) {
        toggles.push(enabled);
      },
    };
    await render(React.createElement(editor.component, props));
    const dialog = document.querySelector('[role="dialog"]');
    const save = [...dialog.querySelectorAll('button[type="submit"]')].at(-1);
    // Off with no model: nothing to hold back.
    assert.equal(save.disabled, false);
    assert.equal(dialog.querySelector('.workflows-route-required'), null);
    await act(async () => dialog.querySelector('input[type="checkbox"]').click());
    // On with an empty model: no "on" write yet, and Save stays blocked.
    assert.deepEqual(toggles, []);
    assert.equal(save.disabled, true);
    assert.equal(dialog.querySelector('.workflows-route-required'), null);
    assert.doesNotMatch(dialog.textContent, /Pick a model to turn this agent on/);
    // Switching back off is written right away.
    await act(async () => dialog.querySelector('input[type="checkbox"]').click());
    assert.deepEqual(toggles, [false]);
    assert.equal(save.disabled, false);
  });

  for (const initiallyDisabled of [false, true]) {
    test(`${editor.name} keeps its model visible across toggles when initially ${initiallyDisabled ? 'off' : 'on'}`, async (t) => {
      const render = harness(t);
      const toggles = [];
      const props = {
        ...editor.props(initiallyDisabled),
        models,
        busy: false,
        onCancel() {},
        onSave() {},
        onToggle(enabled, selection) {
          toggles.push({ enabled, selection });
        },
      };
      await render(React.createElement(editor.component, props));

      const assertModelVisible = (busy = false) => {
        const trigger = modelField(document.querySelector('[role="dialog"]'));
        assert.ok(trigger, 'model controls remain rendered regardless of agent status');
        assert.match(trigger.textContent, /Test model/);
        assert.equal(trigger.disabled, busy, 'only an in-flight operation disables model controls');
      };
      const toggle = document.querySelector('[role="dialog"] input[type="checkbox"]');
      assert.equal(toggle.checked, !initiallyDisabled);
      assertModelVisible();

      await act(async () => toggle.click());
      assert.equal(toggle.checked, initiallyDisabled);
      assertModelVisible();
      await act(async () => toggle.click());
      assert.equal(toggle.checked, !initiallyDisabled);
      assertModelVisible();
      assert.deepEqual(toggles, [
        { enabled: initiallyDisabled, selection: route },
        { enabled: !initiallyDisabled, selection: route },
      ]);

      await render(React.createElement(editor.component, { ...props, busy: true }));
      assertModelVisible(true);
    });
  }
}

for (const [name, component, target] of [
  ['the workflow editor', WorkflowEditorDialog, { pack: { id: 'solo', name: 'Solo' } }],
  ['the agent editor', AgentEditorDialog, { agent: { id: 'mine', name: 'Mine', route } }],
  ['the route editor', RouteEditorDialog, { target: { id: 'worker', label: 'Worker', modelKind: 'agent', route } }],
]) {
  test(`${name} stays open while it saves, so a refusal is seen`, async (t) => {
    const render = harness(t);
    let closed = 0;
    const props = { ...target, models, onCancel: () => (closed += 1), onSave() {}, onDelete() {} };
    const dialog = () => document.querySelector('[role="dialog"]');
    const pressEscape = () =>
      act(async () =>
        dialog().dispatchEvent(
          new dom.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })
        )
      );
    await render(React.createElement(component, { ...props, busy: true }));
    await pressEscape();
    await act(async () => dialog().querySelector('.mx-dialog-close').click());
    assert.equal(closed, 0);
    await render(React.createElement(component, { ...props, busy: false, error: { error: 'save refused' } }));
    assert.match(dialog().textContent, /Something went wrong/);
    await pressEscape();
    assert.equal(closed, 1);
  });
}

test('an off Explore with no model is switched on by picking one, and Save stores that route', async (t) => {
  const render = harness(t);
  dom.window.HTMLElement.prototype.scrollIntoView = () => {};
  const saved = [];
  const toggles = [];
  await render(
    React.createElement(RouteEditorDialog, {
      target: {
        id: 'explore',
        label: 'Explore',
        route: {},
        capability: 'setAgentRoute',
        modelKind: 'agent',
        description: 'Use when Mixdog runs the explore tool.',
        readOnlyDefinition: true,
        disabled: true,
      },
      models,
      busy: false,
      onCancel() {},
      onSave: (value) => saved.push(value),
      onToggle: (enabled) => toggles.push(enabled),
    })
  );
  const dialog = document.querySelector('[role="dialog"]');
  const toggle = dialog.querySelector('input[type="checkbox"]');
  assert.equal(toggle.checked, false);
  await act(async () => modelField(dialog).click());
  await act(async () => new Promise((resolve) => dom.window.requestAnimationFrame(resolve)));
  const modelRow = [...document.querySelectorAll('.route-sheet-row')].find((row) => row.textContent.includes('Model'));
  await act(async () => modelRow.click());
  const option = [...document.querySelectorAll('.route-sheet-flyout--model [role="option"]')].find((row) =>
    row.textContent.includes('Test model')
  );
  await act(async () => option.click());
  assert.equal(toggle.checked, true);
  assert.deepEqual(toggles, [], 'nothing is written before Save');
  await act(async () => dialog.dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true })));
  assert.equal(saved.length, 1);
  assert.equal(saved[0].provider, route.provider);
  assert.equal(saved[0].model, route.model);
  assert.equal(saved[0].disabled, undefined);
});

test('an agent row says Ultrafast only while the model still offers it', () => {
  const route = { provider: 'openai', model: 'gpt-6', fast: true, modelParameters: { serviceTier: 'ultrafast' } };
  const fastOnly = { provider: 'openai', model: 'gpt-6', display: 'GPT-6', fastCapable: true, effortOptions: [] };
  const speed = {
    id: 'serviceTier',
    label: 'Speed',
    kind: 'enum',
    options: [
      { value: 'priority', label: 'Fast' },
      { value: 'ultrafast', label: 'Ultrafast' },
    ],
  };
  const kept = agentRouteSummary(route, [fastOnly]);
  assert.equal(kept.fast, true);
  assert.equal(kept.ultra, false, 'a tier saved under another account is not shown');
  assert.equal(agentRouteSummary(route, [{ ...fastOnly, modelParameterOptions: [speed] }]).ultra, true);
  assert.equal(
    agentRouteSummary(route, []).ultra,
    true,
    'a catalog that has not loaded the model keeps the saved tier'
  );
});

test('Web Search row and dialog ignore Main savedEffort and show what search actually sends', async (t) => {
  const searchModel = {
    provider: 'openai',
    model: 'gpt-5',
    display: 'GPT-5',
    savedEffort: 'low',
    resolvedEffort: 'high',
    effortOptions: [
      { value: 'low', label: 'Low' },
      { value: 'medium', label: 'Medium' },
      { value: 'high', label: 'High' },
    ],
  };
  const pinnedWithoutEffort = { provider: 'openai', model: 'gpt-5' };
  const webSummary = agentRouteSummary(pinnedWithoutEffort, [searchModel], { webSearch: true });
  assert.equal(webSummary.effort, 'high', 'Web Search row shows high instead of Main savedEffort low');

  const agentSummary = agentRouteSummary(pinnedWithoutEffort, [searchModel], { webSearch: false });
  assert.equal(
    agentSummary.effort,
    'high',
    'an agent route with no effort shows what it sends, not the Main saved effort'
  );

  const thinkingLevelSummary = agentRouteSummary(
    { provider: 'gemini', model: 'gemini-3-flash', modelParameters: { thinkingLevel: 'low' } },
    [
      {
        provider: 'gemini',
        model: 'gemini-3-flash',
        display: 'Gemini 3 Flash',
        resolvedEffort: 'high',
        effortOptions: [
          { value: 'low', label: 'Low' },
          { value: 'high', label: 'High' },
        ],
      },
    ]
  );
  assert.equal(thinkingLevelSummary.effort, 'low', 'saved modelParameters.thinkingLevel is shown as the choice');

  const render = harness(t);
  await render(
    React.createElement(RouteEditorDialog, {
      target: {
        id: 'web-search',
        label: 'Web Search',
        modelKind: 'webSearch',
        readOnlyDefinition: true,
        route: pinnedWithoutEffort,
      },
      models: [searchModel],
      busy: false,
      onCancel() {},
      onSave() {},
    })
  );
  const dialog = document.querySelector('[role="dialog"]');
  const triggerText = modelField(dialog).textContent;
  assert.match(triggerText, /High/, 'Web Search dialog trigger displays High, not Main savedEffort Low');
  assert.doesNotMatch(triggerText, /Low/);
});
