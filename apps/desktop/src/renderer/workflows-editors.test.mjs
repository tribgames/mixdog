// The Workflows editors never re-send a stored fallback list the user did not
// edit: a route may keep a fallback that is inactive on the main model's provider
// (the runtime refuses an explicit list that repeats it).
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement'],
});
const { createRoot } = await import('react-dom/client');
const { useWorkflowEditors, routeEditorModels } = await import('./workflows-editors.tsx');
const { RouteEditorDialog } = await import('./workflow-dialogs.tsx');
const { routeWithEditedFallbacks } = await import('./RouteChainEditor.tsx');
test.after(() => dom.window.close());

const DUPLICATE = { provider: 'anthropic-oauth', model: 'claude-sonnet-5-5' };
const OTHER = { provider: 'openai', model: 'gpt-5.4' };
// Stored: main on anthropic-oauth, whose own provider is repeated by a fallback.
const STORED = { provider: 'anthropic-oauth', model: 'claude-opus-5-5', fallbacks: [DUPLICATE, OTHER] };

function mount(t, api = {}, run = async () => ({}), renderDialog = null) {
  const calls = [];
  const mainRoutes = [];
  let editors;
  function Probe() {
    editors = useWorkflowEditors({
      api,
      active: true,
      run: async (capability, args) => {
        calls.push([capability, args]);
        return run(capability, args);
      },
      setError() {},
      setMainRoute: (route) => mainRoutes.push(route),
      onDismiss() {},
    });
    return renderDialog ? renderDialog(editors) : null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return {
    calls,
    mainRoutes,
    editors: () => editors,
    render: () => act(async () => root.render(React.createElement(Probe))),
  };
}

test('routeWithEditedFallbacks omits an unchanged list and keeps an edited one', () => {
  const primaryOnly = { ...STORED, model: 'claude-haiku-5-5' };
  const omitted = routeWithEditedFallbacks(primaryOnly, STORED);
  assert.equal('fallbacks' in omitted, false);
  assert.equal(omitted.model, 'claude-haiku-5-5');
  // The same rows rebuilt with another key order are still unchanged.
  const reordered = { ...primaryOnly, fallbacks: [{ model: DUPLICATE.model, provider: DUPLICATE.provider }, OTHER] };
  assert.equal('fallbacks' in routeWithEditedFallbacks(reordered, STORED), false);
  const edited = { ...STORED, fallbacks: [OTHER] };
  assert.deepEqual(routeWithEditedFallbacks(edited, STORED).fallbacks, [OTHER]);
  const cleared = { ...STORED, fallbacks: [] };
  assert.deepEqual(routeWithEditedFallbacks(cleared, STORED).fallbacks, []);
  assert.equal(
    'fallbacks' in
      routeWithEditedFallbacks({ provider: 'openai', model: 'a', fallbacks: [] }, { provider: 'openai', model: 'a' }),
    false
  );
});

test('the Explore route editor offers no external agent; other agents and Lead offer every model', () => {
  const agent = {
    provider: 'acp-antigravity',
    model: 'gemini-3.8-pro',
    display: 'Antigravity ACP · Gemini 3.8 Pro',
    runner: 'acp',
  };
  const models = [agent, { ...OTHER, display: 'GPT-5.4' }];
  assert.deepEqual(routeEditorModels({ id: 'explore', modelKind: 'agent' }, models, []), [models[1]]);
  assert.deepEqual(routeEditorModels({ id: 'maintainer', modelKind: 'agent' }, models, []), models);
  assert.deepEqual(routeEditorModels({ id: 'lead', modelKind: 'main' }, models, []), models);
});

test('switching an agent on or off sends only the switch, never the stored route', async (t) => {
  const harness = mount(t);
  await harness.render();
  harness.editors().setAgentEnabled('reviewer', true);
  harness.editors().setAgentEnabled('reviewer', false);
  assert.deepEqual(harness.calls, [
    ['setAgentRoute', ['reviewer', { disabled: false }]],
    ['setAgentRoute', ['reviewer', { disabled: true }]],
  ]);
});

for (const capability of ['setAgentRoute', 'setModelRoute']) {
  test(`${capability}: a primary-only edit omits the stored fallbacks; a row edit sends the list`, async (t) => {
    const sent = [];
    const harness = mount(t, {
      async invokeCapability({ args: [selection] }) {
        sent.push(selection);
        return {
          value: {
            preset: { ...selection, id: 'workflow-lead', fallbacks: selection.fallbacks ?? [OTHER, DUPLICATE] },
          },
        };
      },
    });
    await harness.render();
    const target = {
      id: 'reviewer',
      label: 'Reviewer',
      route: STORED,
      capability,
      modelKind: capability === 'setModelRoute' ? 'main' : 'agent',
      description: '',
      readOnlyDefinition: false,
    };
    const submit = async (route) => {
      await act(async () => harness.editors().openRoute(target));
      await act(async () => harness.editors().saveRoute(route));
    };
    const routeOf = () => (capability === 'setModelRoute' ? sent.at(-1) : harness.calls.at(-1)[1][1]);

    await submit({ ...STORED, model: 'claude-haiku-5-5', effort: 'low' });
    assert.equal(routeOf().model, 'claude-haiku-5-5');
    assert.equal('fallbacks' in routeOf(), false, 'the stored list is kept, not re-sent');
    if (capability === 'setModelRoute') {
      assert.deepEqual(harness.mainRoutes.at(-1).fallbacks, [OTHER, DUPLICATE], 'keep the order the host retained');
    }

    await submit({ ...STORED, fallbacks: [OTHER] });
    assert.deepEqual(routeOf().fallbacks, [OTHER], 'a deliberate list edit is sent');
  });
}

// A missing tier on a saved Fast slot is ordinary Fast, not a request to
// inherit the model's remembered parameters.
test('a slot-2-only speed edit sends slot 1 unchanged and shows both speeds as saved', async (t) => {
  const { routeChain } = await import('../shared/core-src/runtime/shared/model-route-chain.mjs');
  const PRIMARY = { provider: 'openai-oauth', model: 'gpt-5', effort: 'high', fast: true };
  const SLOT2 = { provider: 'anthropic-oauth', model: 'claude-opus-4-5', effort: 'high', fast: false };
  const LOADED = { ...PRIMARY, fallbacks: [SLOT2] };
  const sent = [];
  const harness = mount(t, {
    async invokeCapability({ capability, args: [selection] }) {
      assert.equal(capability, 'setRoute');
      sent.push(selection);
      return {
        value: {
          preset: { ...PRIMARY, id: 'workflow-lead', fallbacks: [{ ...SLOT2, fast: true, effortAuto: false }] },
        },
        snapshot: { ...PRIMARY, modelParameters: { serviceTier: 'ultrafast' } },
      };
    },
  });
  await harness.render();
  await act(async () =>
    harness.editors().openRoute({
      id: 'lead',
      label: 'Lead',
      route: LOADED,
      capability: 'setModelRoute',
      modelKind: 'main',
      description: '',
      readOnlyDefinition: true,
    })
  );
  // RouteChainEditor's row edit: only row 2 is replaced, the rest kept as loaded.
  const rows = routeChain(LOADED);
  const next = rows.map((row, at) => (at === 1 ? { ...row, fast: true } : row));
  const [primary, ...fallbacks] = next;
  await act(async () => harness.editors().saveRoute({ ...primary, fallbacks }));

  const payload = sent.at(-1);
  const { fallbacks: sentChain, ...sentPrimary } = payload;
  assert.deepEqual(sentPrimary, { ...PRIMARY, modelParameters: {}, applyToCurrentSession: true, keepMainModel: false });
  assert.deepEqual(sentChain, [{ ...SLOT2, fast: true }], 'slot 2 carries its new speed');

  const shown = harness.mainRoutes.at(-1);
  assert.equal(shown.fast, true);
  assert.equal(shown.modelParameters?.serviceTier, undefined, 'slot 1 still shows ordinary Fast');
  assert.deepEqual(shown.fallbacks, [{ ...SLOT2, fast: true, effortAuto: false }], 'the resolved fallback wins');
});

test('saving an agent definition omits unchanged fallbacks and sends an edited list', async (t) => {
  const harness = mount(t, {
    async invokeCapability({ capability }) {
      return {
        value:
          capability === 'getAgentDefinition'
            ? { id: 'reviewer', name: 'Reviewer', route: STORED, routeConfigured: true }
            : {},
      };
    },
  });
  await harness.render();
  await act(async () => harness.editors().openAgentEditor('reviewer', 'Reviewer', true));
  const saved = () => harness.calls.filter(([capability]) => capability === 'saveAgentDefinition').at(-1)[1][0];
  await act(async () =>
    harness.editors().saveAgent({ id: 'reviewer', route: { ...STORED, model: 'claude-haiku-5-5' } })
  );
  assert.equal(saved().route.model, 'claude-haiku-5-5');
  assert.equal('fallbacks' in saved().route, false);
  await act(async () => harness.editors().saveAgent({ id: 'reviewer', route: { ...STORED, fallbacks: [OTHER] } }));
  assert.deepEqual(saved().route.fallbacks, [OTHER]);
});

// A fake core for role files: a write names the revision it was based on, and a
// stale one is refused as a conflict (the runner then returns undefined).
function roleFiles(initial) {
  const files = Object.fromEntries(initial.map((file) => [file.id, { ...file }]));
  const conflicts = [];
  const failOnce = new Set();
  let next = 0;
  const write = (id, expectedRevision, body, userOverride) => {
    if (failOnce.delete(id)) return undefined;
    if (expectedRevision !== files[id].revision) {
      conflicts.push(id);
      return undefined;
    }
    files[id] = { ...files[id], body, userOverride, revision: `w${++next}` };
    return { ...files[id] };
  };
  return {
    files,
    conflicts,
    failOnce,
    async run(capability, args) {
      if (capability === 'saveInstructionFile') {
        const [{ id, body, expectedRevision }] = args;
        return write(id, expectedRevision, body, true);
      }
      if (capability === 'resetInstructionFile') {
        const [, id, expectedRevision] = args;
        return write(id, expectedRevision, files[id].defaultBody ?? '', false);
      }
      return {};
    },
  };
}

const AGENT_TARGET = {
  id: 'explore',
  label: 'Explore',
  route: { provider: 'openai', model: 'gpt-5.4' },
  capability: 'setAgentRoute',
  modelKind: 'agent',
  description: '',
  readOnlyDefinition: true,
  instructions: { agent: 'explorer', persona: 'explorer-persona' },
};

test('saving a route writes only changed instruction files and resets only a cleared user copy', async (t) => {
  const core = roleFiles([
    { id: 'same', body: 'Kept', revision: 'r1', userOverride: true },
    { id: 'edited', body: 'Old', revision: 'r2', userOverride: false },
    { id: 'cleared-own', body: 'Mine', defaultBody: '', revision: 'r3', userOverride: true },
    { id: 'cleared-default', body: 'Shipped', revision: 'r4', userOverride: false },
  ]);
  const harness = mount(t, {}, core.run);
  await harness.render();
  const adopted = [];
  const edit = (id, body) => ({ body, loaded: { ...core.files[id] }, adopt: (file) => adopted.push(file) });
  await act(async () => harness.editors().openRoute(AGENT_TARGET));
  await act(async () =>
    harness
      .editors()
      .saveRoute(AGENT_TARGET.route, [
        edit('same', '  Kept\n'),
        edit('edited', 'New'),
        edit('cleared-own', '   '),
        edit('cleared-default', ''),
      ])
  );
  assert.deepEqual(
    harness.calls.slice(1),
    [
      ['saveInstructionFile', [{ group: 'role', id: 'edited', body: 'New', expectedRevision: 'r2' }]],
      ['resetInstructionFile', ['role', 'cleared-own', 'r3']],
    ],
    'unchanged files and a cleared file with no user copy are not written'
  );
  assert.deepEqual(
    adopted.map(({ id, revision }) => [id, revision]),
    [
      ['edited', 'w1'],
      ['cleared-own', 'w2'],
    ]
  );
  assert.equal(harness.editors().routeEditor, null, 'a fully saved route closes its dialog');
});

test('a failed instruction write keeps the route dialog open', async (t) => {
  const core = roleFiles([{ id: 'edited', body: 'Old', revision: 'r1', userOverride: false }]);
  core.failOnce.add('edited');
  const harness = mount(t, {}, core.run);
  await harness.render();
  await act(async () => harness.editors().openRoute(AGENT_TARGET));
  await act(async () =>
    harness.editors().saveRoute(AGENT_TARGET.route, [{ body: 'New', loaded: core.files.edited, adopt() {} }])
  );
  assert.equal(harness.editors().routeEditor, AGENT_TARGET);
});

test('a retry after PERSONA.md failed resends only PERSONA.md, without a revision conflict', async (t) => {
  const core = roleFiles([
    { id: 'explorer', body: 'Old rules', defaultBody: 'Shipped', revision: 'r1', userOverride: true },
    { id: 'explorer-persona', body: 'Old tone', defaultBody: '', revision: 'r2', userOverride: true },
  ]);
  const api = {
    async invokeCapability({ capability, args }) {
      assert.equal(capability, 'getInstructionFile');
      return { value: { ...core.files[args[1]] } };
    },
  };
  const harness = mount(t, api, core.run, (editors) =>
    editors.routeEditor
      ? React.createElement(RouteEditorDialog, {
          target: editors.routeEditor,
          api,
          models: [{ provider: 'openai', model: 'gpt-5.4', display: 'GPT-5.4', effortOptions: [] }],
          busy: false,
          onCancel() {},
          onSave: (route, instructions) => void editors.saveRoute(route, instructions),
        })
      : null
  );
  await harness.render();
  await act(async () => harness.editors().openRoute(AGENT_TARGET));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const type = async (label, value) => {
    const area = document.querySelector(`textarea[aria-label="${label}"]`);
    await act(async () => {
      Object.getOwnPropertyDescriptor(dom.window.HTMLTextAreaElement.prototype, 'value').set.call(area, value);
      area.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
    });
  };
  const submit = async () => {
    await act(async () => document.querySelector('form[role="dialog"]').requestSubmit());
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  };
  await type('How it works', 'New rules');
  await type('Personality', 'New tone');
  core.failOnce.add('explorer-persona');
  await submit();
  assert.equal(core.files.explorer.body, 'New rules');
  assert.notEqual(harness.editors().routeEditor, null, 'the failed write leaves the dialog open');

  await submit();
  assert.deepEqual(core.conflicts, [], 'the retry is based on the revisions the first save wrote');
  assert.equal(core.files['explorer-persona'].body, 'New tone');
  assert.deepEqual(
    harness.calls.filter(([capability]) => capability === 'saveInstructionFile').map(([, [{ id }]]) => id),
    ['explorer', 'explorer-persona', 'explorer-persona'],
    'AGENT.md, saved once, is not resent'
  );
  assert.equal(harness.editors().routeEditor, null);
  assert.equal(document.querySelector('[role="dialog"]'), null);
});
