import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { JSDOM } from 'jsdom';
import { dialogTitled, rowTitled } from './test-support/parts.mjs';

const DOM_GLOBALS = ['window', 'document', 'navigator', 'Node', 'HTMLElement', 'Event', 'FormData', 'localStorage'];
const savedGlobals = DOM_GLOBALS.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]);
const dom = new JSDOM('<!doctype html><html><body></body></html>', { url: 'https://mixdog.test/' });
for (const key of DOM_GLOBALS)
  Object.defineProperty(globalThis, key, { configurable: true, writable: true, value: dom.window[key] });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
Object.assign(window, {
  matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
  mixdogDesktop: { rendererDiagnostic() {} },
});
after(() => {
  dom.window.close();
  for (const [key, descriptor] of savedGlobals) {
    if (descriptor) Object.defineProperty(globalThis, key, descriptor);
    else delete globalThis[key];
  }
});

const { createRoot } = await import('react-dom/client');
const { WebhooksPane } = await import('./WebhooksView.tsx');
const { resetSidebarReferenceCache, adoptSidebarReferenceHost, updateSidebarReference } = await import(
  './sidebar-reference-cache.ts'
);

/** A warm sidebar cache holding one legacy webhook, and a mounted WebhooksPane over it. */
async function mountLegacyWebhookPane(t) {
  const api = {
    async invokeCapability() {
      return { value: undefined };
    },
  };
  resetSidebarReferenceCache();
  adoptSidebarReferenceHost(api);
  updateSidebarReference('channelSetup', {
    webhook: { publicUrl: 'https://hooks.mixdog.test' },
    webhooks: [{ name: 'legacy', enabled: true, secretSet: true }],
  });
  updateSidebarReference('projects', []);
  updateSidebarReference('workflows', []);
  updateSidebarReference('providerSetup', {});
  updateSidebarReference('quickProviderModels', []);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    resetSidebarReferenceCache();
  });
  const render = () => act(async () => root.render(React.createElement(WebhooksPane, { api, active: true })));
  return { host, render };
}

test('a legacy webhook without a stored parser lists and opens as the same parser', async (t) => {
  const { host, render } = await mountLegacyWebhookPane(t);
  await render();
  const row = host.querySelector('.routines-open');
  assert.ok(row);
  await act(async () => row.click());
  const edited = document.querySelector('[aria-label="Payload format"] .mx-select-value').textContent;
  assert.equal(edited, 'GitHub');
});

/** Mount the pane over `webhooks` and a catalog holding one user agent; records every capability call. */
async function mountWithAgents(t, webhooks) {
  const calls = [];
  const agents = [
    {
      id: 'github-watcher',
      label: 'GitHub Watcher',
      definition: { name: 'GitHub Watcher' },
      custom: true,
      kind: 'bot',
    },
  ];
  const api = {
    async invokeCapability(request) {
      calls.push(request);
      if (request.capability === 'listAgents') return { value: agents };
      if (request.capability === 'getChannelSetup') return { value: setup };
      return { value: undefined };
    },
  };
  const setup = { webhook: { publicUrl: 'https://hooks.mixdog.test' }, webhooks };
  resetSidebarReferenceCache();
  adoptSidebarReferenceHost(api);
  updateSidebarReference('channelSetup', setup);
  updateSidebarReference('projects', []);
  updateSidebarReference('workflows', []);
  updateSidebarReference('agents', agents);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    resetSidebarReferenceCache();
  });
  await act(async () => root.render(React.createElement(WebhooksPane, { api, active: true })));
  return { host, calls };
}
const pickerValue = () => document.querySelector('[aria-label="Bot"] .mx-select-value').textContent;
const optionLabels = () => [...document.querySelectorAll('[role="option"]')].map((o) => o.textContent.trim());

test('a new webhook picks its agent, Mixy by default, and saves as an agent run', async (t) => {
  const { calls } = await mountWithAgents(t, []);
  await act(async () => document.querySelector('.webhooks-add').click());
  assert.equal(document.querySelector('[aria-label="Webhook model"], [aria-label="Model"]'), null, 'no model picker');
  assert.equal(pickerValue(), 'Mixy');
  await act(async () => document.querySelector('[aria-label="Bot"]').click());
  const labels = optionLabels();
  assert.deepEqual(labels, ['Mixy', 'GitHub Watcher']);
  assert.ok(document.querySelector('[role="option"] .automation-agent-face'), 'options show the agent face');
  const name = document.querySelector('input[name="webhook-name"]');
  name.value = 'issues';
  document.querySelector('textarea[name="webhook-instructions"]').value = 'Triage';
  await act(async () => dialogTitled('Create webhook').requestSubmit());
  const save = calls.find((call) => call.capability === 'saveWebhook');
  assert.equal(save.args[0].owner, 'lead');
  assert.equal(Object.hasOwn(save.args[0], 'model'), false);
  assert.equal(Object.hasOwn(save.args[0], 'runAsAgent'), false);
});

test("a model-only webhook from before opens as Mixy's and saves with no model", async (t) => {
  const { host, calls } = await mountWithAgents(t, [
    { name: 'legacy', instructions: 'Triage', enabled: true, secretSet: true, model: 'anthropic/claude-sonnet-4-6' },
  ]);
  await act(async () => host.querySelector('.routines-open').click());
  assert.equal(pickerValue(), 'Mixy');
  await act(async () => document.querySelector('[aria-label="Bot"]').click());
  assert.deepEqual(optionLabels(), ['Mixy', 'GitHub Watcher'], 'no stored-model choice');
  const watcher = [...document.querySelectorAll('[role="option"]')].find(
    (o) => o.textContent.trim() === 'GitHub Watcher'
  );
  await act(async () => watcher.click());
  await act(async () => dialogTitled('Edit webhook').requestSubmit());
  const moved = calls.findLast((call) => call.capability === 'saveWebhook').args[0];
  assert.deepEqual([moved.owner, Object.hasOwn(moved, 'model')], ['github-watcher', false]);
});

test('a webhook open here that another client changed or deleted keeps its edits and is made again with a new secret', async (t) => {
  const stored = { name: 'issues', instructions: 'Triage', enabled: true, secretSet: true };
  const { host, calls } = await mountWithAgents(t, [stored]);
  const tell = (webhooks) => act(async () => updateSidebarReference('channelSetup', { webhooks }));
  const text = () => document.querySelector('textarea[name="webhook-instructions"]');
  const notice = () => dialogTitled('Edit webhook').querySelector('.changed-elsewhere');
  const saves = () => calls.filter((call) => call.capability === 'saveWebhook');
  const submit = () => act(async () => dialogTitled('Edit webhook').requestSubmit());
  await act(async () => host.querySelector('.routines-open').click());
  text().value = 'Typed here';
  await tell([{ ...stored, instructions: 'Theirs' }]);
  assert.match(notice()?.textContent ?? '', /Changed elsewhere · Load again/);
  assert.equal(text().value, 'Typed here');
  await tell([]);
  assert.equal(notice().textContent, 'Changed elsewhere');
  await submit();
  assert.equal(saves().length, 0, 'the secret went with the webhook');
  assert.match(dialogTitled('Edit webhook').textContent, /no signing secret/);
  const regenerate = [...document.querySelectorAll('button')].find((b) => b.textContent === 'Regenerate secret');
  await act(async () => regenerate.click());
  await submit();
  const [entry] = saves()[0].args;
  assert.deepEqual([entry.name, entry.instructions, entry.overwrite], ['issues', 'Typed here', undefined]);
  assert.match(entry.secret, /^[0-9a-f]{48}$/);
});

test('without a cryptographic random source, regenerating a signing secret reports an error instead of a weak secret', async (t) => {
  const { host, render } = await mountLegacyWebhookPane(t);
  t.mock.method(globalThis.crypto, 'getRandomValues', () => {
    throw new Error('entropy source unavailable');
  });

  await render();
  await act(async () => host.querySelector('.routines-open').click());
  const regenerate = [...document.querySelectorAll('button')].find(
    (button) => button.textContent === 'Regenerate secret'
  );
  assert.ok(regenerate);
  await act(async () => regenerate.click());

  const secrets = [...document.querySelectorAll('input')].filter((field) => /^[0-9a-f]{48}$/.test(field.value));
  assert.deepEqual(secrets, []);
  assert.ok(dialogTitled('Edit webhook').querySelector('.error-notice'));
});

/** Mount the pane with an api that records testWebhook calls and answers with `reply`; `answer` serves the rest. */
async function mountForTest(t, reply, answer = () => ({ value: undefined })) {
  const calls = [];
  const api = {
    async invokeCapability(request) {
      calls.push(request);
      if (request.capability === 'testWebhook') return { value: reply };
      return answer(request);
    },
  };
  resetSidebarReferenceCache();
  adoptSidebarReferenceHost(api);
  updateSidebarReference('channelSetup', {
    webhook: { publicUrl: 'https://hooks.mixdog.test' },
    webhooks: [{ name: 'legacy', enabled: true, secretSet: true }],
  });
  updateSidebarReference('projects', []);
  updateSidebarReference('workflows', []);
  updateSidebarReference('providerSetup', {});
  updateSidebarReference('quickProviderModels', []);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    resetSidebarReferenceCache();
  });
  const show = (active) => act(async () => root.render(React.createElement(WebhooksPane, { api, active })));
  await show(true);
  return { host, calls, show };
}
const buttonByText = (text) => [...document.querySelectorAll('button')].find((b) => b.textContent === text);

test('Send test is disabled once a secret has been regenerated', async (t) => {
  const { host } = await mountForTest(t, { ok: true, status: 200 });
  await act(async () => host.querySelector('.routines-open').click());
  assert.equal(buttonByText('Send test').disabled, false);
  await act(async () => buttonByText('Regenerate secret').click());
  assert.equal(buttonByText('Send test').disabled, true);
  assert.match(rowTitled('Test delivery').textContent, /Save first to test the new secret\./);
});

test('a save that fails after its panel was left is reported as a toast', async (t) => {
  const write = Promise.withResolvers();
  const { host, show } = await mountForTest(t, null, (request) =>
    request.capability === 'saveWebhook' ? write.promise : { value: undefined }
  );
  const { DESKTOP_TOAST_EVENT } = await import('./desktop-toasts.tsx');
  const toasts = [];
  const receive = (event) => toasts.push(event.detail);
  window.addEventListener(DESKTOP_TOAST_EVENT, receive);
  t.after(() => window.removeEventListener(DESKTOP_TOAST_EVENT, receive));
  await act(async () => host.querySelector('.routines-open').click());
  document.querySelector('textarea[name="webhook-instructions"]').value = 'Triage';
  await act(async () => dialogTitled('Edit webhook').requestSubmit());
  await show(false);
  assert.equal(dialogTitled('Edit webhook'), null);
  await act(async () => write.reject(new Error('save refused')));
  // The save that failed heads the toast; the host's own error is its details.
  assert.deepEqual(
    toasts.map(({ tone, text, details }) => [tone, text, details]),
    [['error', "Couldn't save the webhook.", 'save refused']]
  );
});

const WORKSPACE_INTERNAL = 'C:\\Users\\u\\AppData\\Roaming\\mixdog-desktop\\workspace\\unclassified';

async function mountEditorBeforeWorkspace(t) {
  const calls = [];
  let resolveWorkspace;
  const workspace = new Promise((resolve) => {
    resolveWorkspace = () => resolve(WORKSPACE_INTERNAL);
  });
  const api = {
    getTaskWorkspace: () => workspace,
    async invokeCapability(request) {
      calls.push(request);
      if (request.capability === 'getChannelSetup') return { value: setup };
      return { value: undefined };
    },
  };
  const setup = {
    webhook: { publicUrl: 'https://hooks.mixdog.test' },
    webhooks: [{ name: 'hook', instructions: 'Triage', enabled: true, secretSet: true, cwd: WORKSPACE_INTERNAL }],
  };
  resetSidebarReferenceCache();
  adoptSidebarReferenceHost(api);
  updateSidebarReference('channelSetup', setup);
  updateSidebarReference('projects', [{ path: '/repos/alpha', name: 'alpha', alias: '' }]);
  updateSidebarReference('agents', []);
  updateSidebarReference('workflows', []);
  updateSidebarReference('providerSetup', {});
  updateSidebarReference('quickProviderModels', []);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    resetSidebarReferenceCache();
  });
  await act(async () => root.render(React.createElement(WebhooksPane, { api, active: true })));
  await act(async () => host.querySelector('.routines-open').click());
  return {
    resolveWorkspace: () => act(async () => resolveWorkspace()),
    shown: () => document.querySelector('[aria-label="Project"] .mx-select-value').textContent,
    submit: () => act(async () => dialogTitled('Edit webhook').requestSubmit()),
    lastSave: () => calls.findLast((call) => call.capability === 'saveWebhook').args[0],
  };
}

test('an editor opened before the workspace answers guesses nothing, then shows No project', async (t) => {
  const editor = await mountEditorBeforeWorkspace(t);
  assert.equal(editor.shown(), WORKSPACE_INTERNAL, 'unknown workspace: nothing is guessed');
  await editor.resolveWorkspace();
  assert.equal(editor.shown(), 'No project');
});

test('an untouched save writes the webhook’s cwd back unchanged', async (t) => {
  const editor = await mountEditorBeforeWorkspace(t);
  await editor.resolveWorkspace();
  await editor.submit();
  assert.equal(editor.lastSave().cwd, WORKSPACE_INTERNAL);
});

test('picking a project in the editor saves that project as the cwd', async (t) => {
  const editor = await mountEditorBeforeWorkspace(t);
  await editor.resolveWorkspace();
  await act(async () => document.querySelector('[aria-label="Project"]').click());
  const alpha = [...document.querySelectorAll('[role="option"]')].find((o) => o.textContent.trim() === 'alpha');
  await act(async () => alpha.click());
  assert.equal(editor.shown(), 'alpha');
  await editor.submit();
  assert.equal(editor.lastSave().cwd, '/repos/alpha');
});
