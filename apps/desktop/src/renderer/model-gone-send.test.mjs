import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const row = (provider, id, extra = {}) => ({ provider, id, display: id, effortOptions: [], ...extra });
const listed = ({ id, ...rest }) => ({ ...rest, model: id });
const LIVE = row('openai', 'gpt-live');
const GONE = row('openai', 'gpt-dead');
const DEAD = { provider: 'openai', model: 'gpt-dead' };
/** The core's own answer about its lists (`withCatalogState`). */
const lists =
  (models, completeProviders, hiddenModels = {}) =>
  async () => ({
    value: { models, completeProviders, failedProviders: {}, hiddenModels },
  });

test('only the whole list of the route’s own provider says its model is gone', async (t) => {
  installTestDom(t, { expose: ['navigator', 'localStorage'] });
  const { routeModelGone } = await import('./model-gone.ts');
  const gone = (invokeCapability, { provider, model } = DEAD) => {
    window.mixdogDesktop = { invokeCapability };
    return routeModelGone(provider, model);
  };
  const requests = [];
  const answered = lists([LIVE], ['openai']);
  assert.equal(
    await gone((request) => {
      if (request.capability === 'listProviderModels') requests.push(request);
      return answered();
    }),
    true
  );
  assert.deepEqual(requests, [{ capability: 'listProviderModels', args: [{ quick: true, withCatalogState: true }] }]);

  const acp = { provider: 'acp-claude', model: 'default' };
  const custom = { provider: 'custom-lab', model: 'lab-1' };
  for (const [label, invoke, route] of [
    ['listed', lists([LIVE, row('openai', 'gpt-dead')], ['openai'])],
    ['hidden in Model management', lists([LIVE, row('openai', 'gpt-dead', { savedHidden: true })], ['openai'])],
    ['hidden by its provider', lists([LIVE], ['openai'], { openai: ['gpt-dead'] })],
    [
      'a core that does not name its hidden models',
      async () => ({ value: { models: [LIVE], completeProviders: ['openai'], failedProviders: {} } }),
    ],
    ['its listing failed, is stale or still loading', lists([LIVE], [])],
    ['only another provider answered', lists([LIVE, row('anthropic', 'opus')], ['anthropic'])],
    ['unreachable, with no rows', lists([row('anthropic', 'opus')], ['anthropic'])],
    ['an answer with no rows of it', lists([], ['openai'])],
    ['a host that states no lists', async () => ({ value: [LIVE] })],
    ['the read failed', async () => Promise.reject(new Error('connection closed'))],
    ['an external agent', lists([LIVE, row('acp-claude', 'opus', { runner: 'acp' })], ['openai', 'acp-claude']), acp],
    ['a custom provider', lists([row('custom-lab', 'lab-2')], ['custom-lab']), custom],
  ]) {
    assert.equal(await gone(invoke, route), false, label);
  }
});

test('a message on a model that is gone opens the picker and keeps its text; in doubt it is sent', async (t) => {
  const { window, document, root } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'CustomEvent', 'MutationObserver', 'localStorage'],
  });
  const noop = () => {};
  window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  window.requestAnimationFrame ??= globalThis.requestAnimationFrame;
  window.cancelAnimationFrame ??= globalThis.cancelAnimationFrame;
  if (!globalThis.getComputedStyle) {
    globalThis.getComputedStyle = window.getComputedStyle.bind(window);
    t.after(() => delete globalThis.getComputedStyle);
  }
  window.HTMLElement.prototype.scrollIntoView ??= noop;
  window.HTMLElement.prototype.attachEvent ??= noop;
  window.HTMLElement.prototype.detachEvent ??= noop;

  const connected = { api: [{ id: 'openai', authenticated: true }], oauth: [], local: [] };
  const host = { rows: [LIVE], state: lists([LIVE], ['openai']), setup: connected };
  /** What the window asked of its host since it started. */
  const asked = { catalog: 0, lists: 0 };
  const start = () => {
    asked.catalog = 0;
    asked.lists = 0;
    window.mixdogDesktop = {
      rendererDiagnostic: noop,
      listProviderModels: async () => {
        asked.catalog += 1;
        return host.rows.map(listed);
      },
      sessionStreamPosition: async () => ({ epoch: 'unfed', seq: 1, order: 1 }),
      invokeCapability: async (request) => {
        if (request.capability === 'getProviderSetup') return { value: host.setup };
        if (request.capability !== 'listProviderModels') return { value: null };
        asked.lists += 1;
        return host.state();
      },
    };
  };
  start();
  const { ConversationComposerDock } = await import('./conversation-pane-composer-dock.tsx');
  const { invalidateSharedModelCatalogRequest, readCachedModelCatalog, writeCachedModelCatalog } = await import(
    './model-catalog-cache.ts'
  );
  const { OPEN_MODEL_PICKER_EVENT } = await import('./model-picker-event.ts');
  const sent = [];
  const settings = [];
  const actionCache = new Map();
  const actionFor = (name) => {
    if (name === 'composerSubmit') {
      return async (content) => {
        sent.push(content);
        return true;
      };
    }
    if (name === 'composerOnOpenSettings') return (section) => settings.push(section);
    return name === 'composerInvokeResult' ? (action) => action() : noop;
  };
  const actions = new Proxy(
    {},
    {
      get: (_, name) => {
        if (!actionCache.has(name)) actionCache.set(name, actionFor(name));
        return actionCache.get(name);
      },
    }
  );
  const island = {
    wrapSubmit: (submit) => submit,
    approval: null,
    islandFlash: null,
    quotaCard: null,
    quotaResume: null,
  };
  const submission = {
    goalSubmissionId: '',
    reviewItems: [],
    steerItems: [],
    pendingPromptIds: [],
    holdSlashCommand: noop,
    actions,
  };
  const pane = (sessionId, route) =>
    React.createElement(ConversationComposerDock, {
      key: sessionId,
      snapshot: { sessionId, ...route },
      routeSnapshot: { sessionId, ...route },
      sessionAddress: sessionId,
      transitioning: false,
      composerFocusRequest: 0,
      projects: [],
      showProjectSelector: false,
      activeProjectPath: 'C:/work/app',
      activeProjectLabel: 'app',
      onClearProject: noop,
      onSelectProject: noop,
      draftWorkflow: null,
      draftOrchestrationMode: null,
      draftModelSelection: null,
      contextIndicator: null,
      usageReadout: null,
      goalIsland: null,
      onAddProject: noop,
      draftMode: false,
      draftId: '',
      agentMode: false,
      reviewActive: true,
      dropTargetRef: { current: null },
      routeProject: 'C:/work/app',
      island,
      submission,
      settledItems: [],
      openFile: noop,
      recoveryScope: 'pane-gone',
      hasConversation: true,
    });
  const input = () => document.querySelector('textarea');
  const trigger = () => document.querySelector('.model-trigger').textContent;
  const turn = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const picks = [];
  window.addEventListener(OPEN_MODEL_PICKER_EVENT, () => picks.push('asked'));
  let session = 0;
  /** A window opens on a conversation on `route`. */
  const open = async (route, setHost = {}) => {
    Object.assign(host, { rows: [LIVE], state: lists([LIVE], ['openai']), setup: connected }, setHost);
    start();
    session += 1;
    await act(async () => root.render(pane(`sess_gone_${session}`, route)));
    await turn();
    await turn();
  };
  const press = async (text) => {
    picks.length = 0;
    sent.length = 0;
    await act(async () => {
      Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(input(), text);
      input().dispatchEvent(new window.Event('input', { bubbles: true }));
    });
    await act(async () => {
      document
        .querySelector('form.composer')
        .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    });
    await turn();
  };
  const assertPickerOpened = async (text) => {
    await waitFor(() => picks.length);
    await turn();
    assert.deepEqual(sent, [], 'nothing went out');
    assert.equal(input().value, text, 'the text stands');
    await waitFor(() => document.querySelector('.model-catalog-panel'));
  };
  t.after(() => act(async () => root.unmount()));

  // After a restart the cached catalog still names the model, so the window reads none of its own.
  writeCachedModelCatalog([listed(LIVE), listed(GONE)]);
  await open(DEAD);
  assert.match(trigger(), /dead/i);
  assert.equal(asked.catalog, 0);
  await press('hello');
  await assertPickerOpened('hello');
  await waitFor(() => /Select model/.test(trigger()));

  // Dropped while the window is open: its own catalog says so before the lists it holds do.
  await open(DEAD, { rows: [LIVE, GONE], state: lists([LIVE, GONE], ['openai']) });
  Object.assign(host, { rows: [LIVE], state: lists([LIVE], ['openai']) });
  await act(async () => invalidateSharedModelCatalogRequest());
  await waitFor(() => /Select model/.test(trigger()));
  await press('again');
  await assertPickerOpened('again');

  // A slash command runs on no model.
  await open(DEAD);
  await press('/context');
  assert.deepEqual(picks, []);

  // `reads`: the core is asked once as the window opens, and again at the send only while it could not say.
  for (const [label, route, reads, setHost] of [
    ['a model the list names', { provider: 'openai', model: 'gpt-live' }, 1, {}],
    ['a hidden model', DEAD, 1, { state: lists([LIVE], ['openai'], { openai: ['gpt-dead'] }) }],
    ['a listing that failed', DEAD, 2, { state: lists([LIVE], []) }],
    ['a core that does not answer', DEAD, 2, { state: async () => Promise.reject(new Error('connection closed')) }],
    ['an older core', DEAD, 1, { state: async () => ({ value: [LIVE] }) }],
    ['a custom provider', { provider: 'custom-lab', model: 'lab-1' }, 1, {}],
    ['an external agent', { provider: 'acp-claude', model: 'default' }, 1, {}],
  ]) {
    await open(route, setHost);
    await press(label);
    await waitFor(() => sent.length);
    assert.deepEqual(sent, [label], label);
    assert.deepEqual(picks, [], `${label}: no picker`);
    assert.equal(asked.lists, reads, `${label}: the reads of the core's lists`);
  }

  // The last provider is disconnected.
  await open({ provider: 'openai', model: 'gpt-live' });
  assert.match(trigger(), /live/i);
  const disconnected = {
    rows: [],
    state: lists([], []),
    setup: { ...connected, api: [{ id: 'openai', authenticated: false }] },
  };
  Object.assign(host, disconnected);
  await act(async () => invalidateSharedModelCatalogRequest());
  await waitFor(() => /Connect a provider/.test(trigger()));
  assert.deepEqual(readCachedModelCatalog().models, []);
  await press('later');
  await waitFor(() => settings.length);
  assert.deepEqual(settings, ['providers']);
  assert.deepEqual(sent, []);
  assert.equal(input().value, 'later');

  // It was disconnected while this window was closed: only its cached catalog still names the model.
  writeCachedModelCatalog([listed(LIVE)]);
  await open({ provider: 'openai', model: 'gpt-live' }, disconnected);
  await waitFor(() => /Connect a provider/.test(trigger()));
});
