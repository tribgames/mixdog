// What is tapped over a phone's stored last view (remote-stored-view.ts) is refused for good: not kept, not repeated, never sent
// once the PC has answered.
import assert from 'node:assert/strict';
import test from 'node:test';

import { markStoredViewShown, setRemoteConnectionState } from './remote-connection-state.ts';
import { createPhoneApi } from './remote-shim-phone.ts';
import { createRemoteShimContext } from './remote-shim-state.ts';
import { installTestDom } from './test-support/test-dom.mjs';

const REFUSED = 'MIXDOG_STORED_VIEW_REFUSED';
const never = () => new Promise(() => {});
const settle = () => new Promise((resolve) => setTimeout(resolve, 30));

function page(t) {
  const { window } = installTestDom(t, {
    jsdom: { url: 'https://relay.example/d/0a1b2c3d4e5f60718293a4b5c6d7e8f9/', pretendToBeVisual: true },
    expose: ['localStorage', 'location', 'navigator', 'Event', 'CustomEvent'],
  });
  setRemoteConnectionState('connecting');
  markStoredViewShown();
  return window;
}

/** The phone's own API, its PC still to answer. */
function phoneApi(t) {
  page(t);
  const ctx = createRemoteShimContext();
  ctx.waitForCredential = never;
  const calls = Object.fromEntries(ANSWERED.map((method) => [method, async () => ({})]));
  const adapter = { group: 'test', calls };
  return createPhoneApi(ctx, [adapter], { version: '1.0.0', createSocket: never, suspendApplies: () => false });
}

/** What the test's PC would answer, were it connected. */
const ANSWERED = [
  'submitToSession',
  'submitNewTask',
  'invokeCapability',
  'abortSession',
  'resolveToolApprovalForSession',
  'deleteSession',
  'openAgentHome',
  'updateActivityRailPins',
  'updateSetting',
  'writeMarkdownDefaultView',
  'writeReplyStyle',
  'setConversationNotification',
  'gitCommitPaths',
  'writeProjectFile',
  'termDispose',
  'visualizeCommand',
  'visualizeExport',
  'listProjects',
  'prefetchSession',
  'readSettings',
];

const TAPS = {
  'a message': (api) => api.submitToSession('s1', 'text'),
  'a new task': (api) => api.submitNewTask('text', {}, {}),
  'Retry of a failed turn': (api) =>
    api.invokeCapability({ capability: 'retryFailedTurn', sessionId: 's1', args: ['s1', 't1'] }),
  'Retry that sends the prompt again': (api) => api.submitToSession('s1', 'text', { retryFailedTurn: true }),
  Stop: (api) => api.abortSession('s1'),
  'Allow on a card': (api) => api.resolveToolApprovalForSession('s1', 'a1', 'allow'),
  'delete a conversation': (api) => api.deleteSession('s1'),
  'open a new bot': (api) => api.openAgentHome('bot'),
  'the bar’s pins': (api) => api.updateActivityRailPins(['search']),
  'a setting': (api) => api.updateSetting('keepAwake', true),
  'the Markdown default view': (api) => api.writeMarkdownDefaultView('source'),
  'the reply style': (api) => api.writeReplyStyle('full'),
  'a notification setting': (api) => api.setConversationNotification({ kind: 'session', id: 's1' }, { mode: 'muted' }),
  commit: (api) => api.gitCommitPaths('C:/work', 'message', ['a']),
  'save a file': (api) => api.writeProjectFile('C:/work', 'a', 'text', ''),
  'close a terminal': (api) => api.termDispose('term1'),
  'restore a version': (api) => api.visualizeCommand({ sessionId: 's1', tabId: 'v1', action: 'restore', version: 1 }),
  'export a panel': (api) => api.visualizeExport('s1', 'v1', 'png', 0),
};
for (const [what, tap] of Object.entries(TAPS)) {
  test(`over a stored view, ${what} is refused for good`, async (t) => {
    const api = phoneApi(t);
    const outcome = await Promise.race([
      tap(api).then(
        () => 'sent',
        (error) => error
      ),
      settle().then(() => 'kept for later'),
    ]);
    assert.equal(outcome.code ?? outcome, REFUSED);
    assert.equal(outcome.message, 'Check the connection, then try again.');
  });
}

test('over a stored view, what the app reads waits for the PC', async (t) => {
  const api = phoneApi(t);
  for (const read of [
    api.listProjects(),
    api.prefetchSession('s2'),
    api.readSettings(),
    api.invokeCapability({ capability: 'getBotOrder', args: [] }),
  ]) {
    const outcome = await Promise.race([
      read.then(
        () => 'answered',
        (error) => error.code ?? String(error)
      ),
      settle().then(() => 'waits'),
    ]);
    assert.equal(outcome, 'waits');
  }
});

/** A PC whose reads are answered only once it is connected, when it also takes changes again. */
function slowHost(t) {
  const window = page(t);
  const changes = [];
  let connected = () => {};
  const answered = new Promise((resolve) => {
    connected = resolve;
  });
  const reads = {
    getBotOrder: { order: ['bot-a', 'bot-b'] },
    getAgentDefinition: { revision: 'r1' },
    inheritancePreflight: { known: true, fits: true },
    mcpStatus: { servers: [], googleClient: true },
  };
  window.mixdogDesktop = {
    invokeCapability: async ({ capability }) => {
      if (!(capability in reads)) {
        changes.push(capability);
        return { value: {} };
      }
      await answered;
      return { value: reads[capability] };
    },
  };
  return {
    answered,
    changes,
    async connect() {
      setRemoteConnectionState('connected');
      connected();
      await settle();
    },
  };
}

test('a fork tapped over a stored view makes no session once its preflight is answered', async (t) => {
  const { inheritSessionDirectly } = await import('./session-inheritance.ts');
  const host = slowHost(t);
  const forks = [];
  const tapped = inheritSessionDirectly('s1', { provider: 'p', model: 'm' }, async (id) => void forks.push(id)).catch(
    (error) => error.code
  );
  await host.connect();
  assert.deepEqual([await tapped, forks], [REFUSED, []]);
});

test('a connector’s Connect tapped over a stored view signs nothing in later', async (t) => {
  const { connectCatalogConnector, connectorLoginState } = await import('./connector-connect.ts');
  const { connectorById } = await import('../shared/core-src/runtime/shared/connector-catalog.mjs');
  const host = slowHost(t);
  const tapped = connectCatalogConnector(connectorById('notion')).catch((error) => error.code);
  await host.connect();
  assert.deepEqual([await tapped, host.changes, connectorLoginState('', 'notion')], [REFUSED, [], null]);
});

test('a bot renamed over a stored view keeps its name', async (t) => {
  const { overridePromptAction } = await import('./app-confirm.tsx');
  const { agentContactMenuItems } = await import('./agent-profile-actions.ts');
  const host = slowHost(t);
  overridePromptAction(() => 'New name');
  t.after(() => overridePromptAction(null));
  agentContactMenuItems({ agentId: 'bot', name: 'Bot', mixy: false }, { onOpen() {}, onProfile() {} }, {}, 'sidebar')
    .find(({ id }) => id === 'agent-rename')
    .onSelect();
  await settle();
  await host.connect();
  assert.deepEqual(host.changes, []);
});

test('a file link tapped over a stored view opens nothing later', async (t) => {
  const { default: React, act } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const { preloadSyncMarkdownParser } = await import('./markdown-worker-client.ts');
  const { default: MarkdownBody } = await import('./MarkdownBody.tsx');
  const { MarkdownOpenFileContext } = await import('./MarkdownLink.tsx');
  const { setLinkOpenPlace } = await import('./link-open-place-preference.ts');
  await preloadSyncMarkdownParser();
  const host = slowHost(t);
  const opened = [];
  window.mixdogDesktop.resolveLocalPaths = async ([absolutePath]) => {
    await host.answered;
    return [{ absolutePath, dir: false, projectPath: 'C:/work', relPath: 'notes.md' }];
  };
  const root = createRoot(document.body.appendChild(document.createElement('main')));
  await act(async () =>
    root.render(
      React.createElement(
        MarkdownOpenFileContext.Provider,
        { value: (...args) => opened.push(args) },
        React.createElement(MarkdownBody, { text: 'See [notes](C:/work/notes.md)', copyControl: () => null })
      )
    )
  );
  await act(async () => document.querySelector('a').click());
  assert.equal(document.querySelector('[role="menu"]'), null, 'nor asks where');
  await act(async () => host.connect());
  assert.deepEqual(opened, []);
  setLinkOpenPlace('inside');
  await act(async () => document.querySelector('a').click());
  await act(async () => settle());
  assert.equal(opened.length, 1, 'tapped again, it opens');
  await act(async () => root.unmount());
});

test('an order dropped over a stored view is not written over the PC’s', async (t) => {
  const { moveProvider, PROVIDER_PREFIX, resetBotOrder } = await import('./bot-order-store.ts');
  resetBotOrder();
  t.after(() => resetBotOrder());
  const host = slowHost(t);
  moveProvider(PROVIDER_PREFIX, ['p1', 'p2'], 'p1', 'p2');
  await settle();
  await host.connect();
  assert.deepEqual(host.changes, []);
});
