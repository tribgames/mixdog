// The Agents pane's "새 에이전트" dialog: Create waits for a name, the save
// carries the picked mascot and the instruction files, and a created agent
// greets the user once through a hidden kickoff in its home thread.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { rowTitled } from './test-support/parts.mjs';
import { installTestDom, toolModulesSource } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'Event'],
});
const { createRoot } = await import('react-dom/client');
const { AgentCreateDialog, AgentCreateForm } = await import('./agent-create-dialog.tsx');
const { agentBodyFromBrief } = await import('./workflow-dialogs.tsx');
const { hasUnsentInput } = await import('./unsent-input.ts');
test.after(() => dom.window.close());

const models = [{ provider: 'openai', model: 'test-model', display: 'Test model', effortOptions: [] }];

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

async function type(input, value) {
  const proto =
    input instanceof dom.window.HTMLTextAreaElement ? dom.window.HTMLTextAreaElement : dom.window.HTMLInputElement;
  Object.getOwnPropertyDescriptor(proto.prototype, 'value').set.call(input, value);
  await act(async () => input.dispatchEvent(new dom.window.Event('input', { bubbles: true })));
}

const dialog = () => document.querySelector('.mx-dialog-card');
const nameField = () => dialog().querySelector('input[name="agent-name"]');
async function renderForm(t, props = {}) {
  const render = harness(t);
  const saved = [];
  await render(
    React.createElement(AgentCreateForm, {
      models,
      initialRoute: { provider: 'openai', model: 'test-model' },
      busy: false,
      onCancel() {},
      onSave: (payload) => saved.push(payload),
      ...props,
    })
  );
  return saved;
}

const submitForm = () =>
  act(async () => dialog().dispatchEvent(new dom.window.Event('submit', { bubbles: true, cancelable: true })));

test('the save carries the picked avatar, model and job', async (t) => {
  const saved = await renderForm(t);
  await type(nameField(), 'GitHub Watcher');
  assert.equal(dialog().querySelector('.agent-avatar-tabs'), null);
  assert.deepEqual(
    [...dialog().querySelectorAll('[data-species]')].map((button) => button.dataset.species),
    ['labrador', 'shepherd', 'terrier', 'corgi', 'husky', 'shiba']
  );
  assert.equal(dialog().querySelectorAll('[data-accessory]').length, 6);
  await act(async () => dialog().querySelector('[data-species="shepherd"]').click());
  await act(async () => dialog().querySelector('[data-accessory="collar"]').click());
  assert.equal(dialog().querySelector('[data-expression]'), null, 'no expression row: motions carry it');
  await act(async () => dialog().querySelector('[data-color="#5b9bff"]').click());
  assert.equal(dialog().querySelector('[data-species="shepherd"]').getAttribute('aria-pressed'), 'true');
  assert.equal(dialog().querySelector('[data-signature]'), null, 'only the representative offers its own look');
  const preview = dialog().querySelector('.agent-create-preview');
  assert.equal(preview.dataset.look, 'shepherd-collar-calm', 'new picks keep the default expression');
  assert.equal(preview.dataset.color, '#5b9bff');
  await type(dialog().querySelector('input[name="agent-description"]'), 'Sum up new PRs');
  await submitForm();
  assert.equal(saved.length, 1);
  assert.deepEqual(saved[0].avatar, {
    kind: 'mascot',
    species: 'shepherd',
    accessory: 'collar',
    expression: 'calm',
    color: '#5b9bff',
  });
  assert.equal(saved[0].name, 'GitHub Watcher');
  assert.equal(saved[0].description, 'Sum up new PRs');
  assert.deepEqual(saved[0].route, { provider: 'openai', model: 'test-model' });
  assert.equal(
    saved[0].body,
    agentBodyFromBrief('GitHub Watcher', 'Sum up new PRs'),
    'an empty 일하는 방식 saves a body from the name and 하는 일'
  );
  assert.match(saved[0].body, /^# GitHub Watcher\n\nSum up new PRs\n\n- Help the user/);
});

test('a picked face or instruction file holds a reload while it is read', async (t) => {
  const face = Promise.withResolvers();
  const text = Promise.withResolvers();
  await renderForm(t, { prepareImage: () => face.promise });
  await act(async () => dialog().querySelectorAll('[role="radio"]')[1].click());
  const pick = (row, file) => {
    const input = row.querySelector('input[type="file"]');
    Object.defineProperty(input, 'files', { configurable: true, value: [file] });
    return act(async () => input.dispatchEvent(new dom.window.Event('change', { bubbles: true })));
  };
  assert.equal(hasUnsentInput(), false);
  await pick(dialog().querySelector('.agent-avatar-state[data-state="idle"]'), {
    type: 'image/gif',
    size: 6,
    name: 'idle.gif',
  });
  assert.equal(hasUnsentInput(), true);
  await act(async () => face.reject(new Error('not a picture')));
  assert.equal(hasUnsentInput(), false, 'an unreadable one holds nothing');
  await pick(rowTitled('Personality', dialog()), { name: 'me.md', size: 2, text: () => text.promise });
  assert.equal(hasUnsentInput(), true);
  await act(async () => text.resolve('hi'));
  assert.equal(dialog().querySelector('textarea[aria-label="Personality"]').value, 'hi');
  assert.equal(hasUnsentInput(), false, 'the form is in no dialog with a box here');
});

test('creating from the dialog greets once and opens the home thread', async (t) => {
  const render = harness(t);
  const calls = [];
  // The agent, workflow and web-search reference sets are pushed sections, not capability reads: the mutation's
  // refresh waits for each one the core has not published.
  const core = toolModulesSource();
  core.publishSection('agents', []);
  core.publishSection('workflows', []);
  core.publishSection('webSearch', {});
  core.publishSection('providerSetup', null);
  dom.window.mixdogDesktop = {
    sections: core.sections,
    invokeCapability: async ({ capability, args }) => {
      calls.push(['capability', capability]);
      // A dialog-made agent is a bot: the explicit marker, never "unmarked = bot".
      if (capability === 'saveAgentDefinition') assert.equal(args[0].kind, 'bot');
      if (capability === 'saveAgentDefinition') return { value: { id: 'github-watcher', name: args[0].name } };
      return { value: null };
    },
    listProviderModels: async () => models,
    openAgentHome: async (id) => {
      calls.push(['open', id]);
      return { sessionId: `sess_home_${id}` };
    },
    submitToSession: async (sessionId, _prompt, options) => {
      calls.push(['submit', sessionId, options]);
      return true;
    },
  };
  t.after(() => delete dom.window.mixdogDesktop);
  const opened = [];
  let closed = 0;
  await render(
    React.createElement(AgentCreateDialog, {
      initialRoute: { provider: 'openai', model: 'test-model' },
      onClose: () => (closed += 1),
      onCreated: (sessionId, name) => opened.push([sessionId, name]),
    })
  );
  await type(nameField(), 'GitHub Watcher');
  await submitForm();
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  assert.equal(closed, 1);
  assert.deepEqual(
    calls.filter(([kind]) => kind !== 'capability'),
    [
      ['open', 'github-watcher'],
      ['submit', 'sess_home_github-watcher', { kickoff: true }],
    ]
  );
  assert.deepEqual(opened, [['sess_home_github-watcher', 'GitHub Watcher']]);
});

test('the form stays open while the bot is made, so a refusal is seen', async (t) => {
  const render = harness(t);
  let closed = 0;
  const props = { models, onCancel: () => (closed += 1), onSave() {} };
  await render(React.createElement(AgentCreateForm, { ...props, busy: true }));
  const close = () => act(async () => dom.window.document.querySelector('.mx-dialog-close').click());
  await close();
  assert.equal(closed, 0);
  await render(React.createElement(AgentCreateForm, { ...props, busy: false, error: { error: 'refused' } }));
  await close();
  assert.equal(closed, 1);
});
