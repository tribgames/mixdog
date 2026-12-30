import assert from 'node:assert/strict';
import test from 'node:test';
import { waitFor } from '../test-support/wait-for.mjs';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { dialogTitled } from '../test-support/parts.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Event', 'CustomEvent'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

/** Scripted host: `handlers[capability](...args)` answers each call. */
const calls = [];
let handlers = {};
window.mixdogDesktop = {
  setTitleBarDimmed() {},
  rendererDiagnostic() {},
  openExternal: async () => {},
  async invokeCapability({ capability, args }) {
    calls.push([capability, args]);
    const handler = handlers[capability];
    if (!handler) throw new Error(`unexpected ${capability}`);
    return { value: await handler(...(args || [])) };
  },
};

const { detectConnectorSource, uniqueServerName } = await import(
  '../connectors-model.ts'
);
const { connectCatalogConnector, connectorLoginState, cancelConnectorLogin } = await import(
  '../connector-connect.ts'
);
const { connectorById } = await import('../../shared/core-src/runtime/shared/connector-catalog.mjs');
const { CategoryPanel } = await import('./capability-panels.tsx');
const { McpEditorDialog } = await import('./mcp-editor-dialog.tsx');

const SKILL = 'secret-skill-name';
const servers = [
  { name: 'notion-2', connector: 'notion', enabled: true, connected: true, status: 'connected', source: 'config' },
  // A custom Notion server the user made: never adopted into the catalog row.
  { name: 'notion', enabled: true, connected: false, authRequired: true, status: 'sign-in required', source: 'config' },
  { name: 'unitymcp', enabled: true, connected: true, status: 'connected', source: 'config' },
  { name: 'broken', enabled: true, connected: false, error: 'spawn ENOENT', status: 'failed', source: 'config' },
  { name: 'off', enabled: false, connected: false, status: 'disabled', source: 'config' },
  {
    name: 'docs-search',
    enabled: true,
    connected: true,
    status: 'connected',
    source: 'plugin',
    owner: { kind: 'plugin', id: 'docs-pack', key: 'search' },
    tools: [{ name: 'search', annotations: { readOnlyHint: true } }, { name: 'write' }],
  },
];
const plugins = [
  {
    id: 'docs-pack',
    name: 'docs-pack',
    title: 'Docs pack',
    enabled: true,
    managed: true,
    hooks: true,
    root: 'C:/data/plugins/docs-pack',
    mcpServers: [{ name: 'docs-search' }],
  },
  { id: 'skills-only', name: 'skills-only', title: 'Skills only', enabled: true, skillCount: 3, mcpServers: [] },
  { id: 'hooks-only', name: 'hooks-only', title: 'Hooks only', enabled: true, hooks: true, mcpServers: [] },
  {
    id: 'broken-mcp',
    name: 'broken-mcp',
    title: 'Broken MCP',
    enabled: true,
    mcpServers: [],
    mcpErrors: [{ message: 'bad' }],
  },
];

test('a pasted address or command is detected, never run', () => {
  assert.deepEqual(detectConnectorSource('https://mcp.example.com/sse'), {
    kind: 'mcp-url',
    alternatives: [],
    name: 'example',
    url: 'https://mcp.example.com/sse',
  });
  const npx = detectConnectorSource('npx -y "@example/unity-mcp@1.2" --port 3');
  assert.equal(npx.kind, 'mcp-command');
  assert.equal(npx.command, 'npx');
  assert.deepEqual(npx.args, ['-y', '@example/unity-mcp@1.2', '--port', '3']);
  assert.equal(npx.name, 'unity-mcp');
  assert.equal(detectConnectorSource('https://github.com/org/plugin').kind, 'plugin');
  assert.equal(detectConnectorSource('org/plugin').kind, 'plugin');
  assert.equal(detectConnectorSource('git@github.com:org/plugin.git').kind, 'plugin');
  const ambiguous = detectConnectorSource('https://tools.example.com/connect');
  assert.equal(ambiguous.kind, 'mcp-url');
  assert.deepEqual(ambiguous.alternatives, ['plugin']);
  assert.deepEqual(detectConnectorSource('C:\\tools\\server.exe').alternatives, ['mcp-command']);
  assert.equal(detectConnectorSource('notion'), null);
  assert.equal(detectConnectorSource('  '), null);
  assert.equal(uniqueServerName('Notion', ['notion', 'notion-2']), 'notion-3');
});

function panelContext(overrides = {}) {
  return {
    api: {},
    data: {
      mcp: { servers },
      plugins: { plugins },
      skills: { skills: [{ name: SKILL, owner: { kind: 'plugin', id: 'skills-only' } }] },
      disabledSkills: { disabled: [] },
      toolModules: {},
      __loadedSections: ['mcp', 'plugins', 'skills', 'toolModules'],
    },
    snapshot: null,
    pending: '',
    async run(capability, args) {
      calls.push([`run:${capability}`, args]);
      return {};
    },
    async refreshExtensions() {},
    async route() {},
    async setFast() {},
    confirm() {},
    notice() {},
    updaterState: { status: 'disabled' },
    async checkDesktopUpdate() {},
    async installDesktopUpdate() {},
    ...overrides,
  };
}

async function render(element) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(element));
  return {
    host,
    async unmount() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

const button = (scope, label) =>
  [...scope.querySelectorAll('button')].find(
    (node) => node.textContent.trim() === label || node.getAttribute('aria-label') === label
  );

async function click(node) {
  assert.ok(node, 'button exists');
  await act(async () => node.dispatchEvent(new window.MouseEvent('click', { bubbles: true })));
}

test('the catalog OAuth row goes 연결 → browser sign-in → 연결됨, and a retry keeps the id', async () => {
  let live = servers.filter((server) => server.name === 'notion');
  let flowState = 'pending';
  calls.length = 0;
  handlers = {
    mcpStatus: () => ({ servers: live }),
    // The host picks the free account name, whatever the custom servers hold.
    addConnectorAccount: (input) => {
      live = [...live, { name: 'notion-2', connector: input.connector, enabled: true, authRequired: true }];
      return { name: 'notion', account: 'notion-2' };
    },
    beginMcpOAuthLogin: () => ({ flowId: 'f1', state: 'pending', url: 'https://mcp.notion.com/authorize' }),
    getMcpOAuthLoginStatus: () => ({
      flowId: 'f1',
      state: flowState,
      error: flowState === 'failed' ? 'denied' : undefined,
    }),
    cancelMcpOAuthLogin: () => ({ state: 'cancelled' }),
  };
  const notion = connectorById('notion');
  await connectCatalogConnector(notion);
  const added = calls.find(([capability]) => capability === 'addConnectorAccount')[1][0];
  assert.equal(added.connector, 'notion');
  assert.ok(!calls.some(([capability]) => capability === 'addMcpServer'));
  assert.deepEqual(calls.find(([capability]) => capability === 'beginMcpOAuthLogin')[1], ['notion-2']);
  assert.equal(connectorLoginState('notion-2').phase, 'browser');

  // The row shows the inline sign-in with 취소.
  const pane = await render(
    React.createElement(CategoryPanel, {
      category: 'connectors',
      context: panelContext({ data: { mcp: { servers: live }, plugins: { plugins: [] }, __loadedSections: ['mcp'] } }),
    })
  );
  const row = pane.host.querySelector('[data-connector-row="notion"]');
  assert.match(row.textContent, /Sign in in your browser…/);
  assert.equal(row.querySelector('.mx-button').textContent, 'Cancel');

  // A failed sign-in says so, with its reason, and offers 다시 시도.
  flowState = 'failed';
  await waitFor(() => connectorLoginState('notion-2').phase === 'failed');
  assert.equal(connectorLoginState('notion-2').phase, 'failed');
  await act(async () => {});
  const failed = pane.host.querySelector('[data-connector-row="notion"]');
  const failedTag = failed.querySelector('.sidebar-resource-title > .sidebar-resource-tag');
  assert.equal(failedTag.textContent, 'Failed');
  assert.match(failedTag.title, /Couldn't connect/);
  assert.doesNotMatch(failed.textContent, /Couldn't connect/, 'the reason is the tooltip, not inline text');
  assert.equal(failed.querySelector('.mx-button').textContent, 'Try again');

  // Retry: same id, no second add; connected only once the host says so.
  calls.length = 0;
  flowState = 'complete';
  live = live.map((server) => (server.name === 'notion-2' ? { ...server, connected: true } : server));
  await connectCatalogConnector(notion);
  assert.ok(!calls.some(([capability]) => capability === 'addConnectorAccount'));
  assert.deepEqual(calls.find(([capability]) => capability === 'beginMcpOAuthLogin')[1], ['notion-2']);
  await waitFor(() => connectorLoginState('notion-2').phase === 'connected');
  assert.equal(connectorLoginState('notion-2').phase, 'connected');
  assert.ok(calls.filter(([capability]) => capability === 'mcpStatus').length >= 2, 'the host status confirmed it');
  cancelConnectorLogin('notion-2');
  await pane.unmount();
});

const rowOf = (scope, id) => scope.querySelector(`[data-connector-row="${id}"]`);
const settle = (ms = 0) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));

test('연결 해제 switches a plugin server off; 플러그인 삭제… shows its impact first', async () => {
  handlers = { mcpStatus: () => ({ servers }) };
  calls.length = 0;
  const pane = await render(React.createElement(CategoryPanel, { category: 'connectors', context: panelContext() }));
  // Expand the package, open its server.
  await click(pane.host.querySelector('[data-connector-package="docs-pack"] .connectors-row-action button'));
  await click(pane.host.querySelector('[data-connector-row="docs-search"] button'));
  await click(button(document.body, 'Disconnect'));
  assert.deepEqual(
    calls.filter(([name]) => name.startsWith('run:')),
    [['run:setMcpServerEnabled', ['docs-search', false]]]
  );

  calls.length = 0;
  await click(pane.host.querySelector('[data-connector-row="docs-search"] button'));
  await click(button(document.body, 'Remove plugin…'));
  const impact = dialogTitled('Remove Docs pack?');
  assert.match(impact.textContent, /docs-search/);
  assert.match(impact.textContent, /Its hooks stop running\./);
  assert.match(impact.textContent, /C:\/data\/plugins\/docs-pack/);
  assert.deepEqual(calls, [], 'nothing is removed before confirming');
  await click(button(impact, 'Remove plugin'));
  assert.equal(calls.filter(([name]) => name === 'run:removePlugin').length, 1);
  await pane.unmount();
});

test('the server id is immutable in the editor; a plugin config is read-only', async () => {
  const props = { busy: false, onClose() {}, onSave() {} };
  const edit = await render(
    React.createElement(McpEditorDialog, {
      ...props,
      server: { name: 'unitymcp', config: { type: 'stdio', command: 'npx' } },
    })
  );
  assert.equal(document.body.querySelector('input[name="mcp-name"]').readOnly, true);
  await edit.unmount();
  const create = await render(React.createElement(McpEditorDialog, { ...props, server: null }));
  assert.equal(document.body.querySelector('input[name="mcp-name"]').readOnly, false);
  await create.unmount();
  const owned = await render(
    React.createElement(McpEditorDialog, {
      ...props,
      readOnly: true,
      server: { name: 'docs-search', config: { type: 'stdio', command: 'node' } },
    })
  );
  assert.equal(button(document.body, 'Save'), undefined);
  assert.equal(document.body.querySelector('input[name="mcp-command"]').disabled, true);
  await owned.unmount();
});

const gmailPair = () => [
  {
    name: 'gmail',
    connector: 'gmail',
    enabled: true,
    connected: true,
    status: 'connected',
    source: 'config',
    oauth: { signedIn: true, account: 'work@example.com' },
  },
  {
    name: 'gmail-2',
    connector: 'gmail',
    enabled: true,
    connected: true,
    status: 'connected',
    source: 'config',
    appPassword: { account: 'me@gmail.com' },
  },
];

test('Gmail takes no new Google sign-in; an app-password address already connected is reconnected, not duplicated', async () => {
  const live = gmailPair();
  calls.length = 0;
  handlers = {
    mcpStatus: () => ({ servers: live }),
    addMcpServer: () => ({}),
    beginMcpOAuthLogin: () => ({ flowId: 'f2', state: 'pending', url: 'https://accounts.google.com/x' }),
    getMcpOAuthLoginStatus: () => ({ flowId: 'f2', state: 'pending' }),
    cancelMcpOAuthLogin: () => ({ state: 'cancelled' }),
    removeMcpServer: () => ({ signIn: 'removed', revoked: false }),
  };
  await assert.rejects(
    connectCatalogConnector(connectorById('gmail'), '', null, { add: true }),
    /app password only/,
    'Gmail takes no new Google sign-in'
  );
  assert.ok(!calls.some(([capability]) => ['addMcpServer', 'beginMcpOAuthLogin'].includes(capability)));

  // An app-password account of an address already connected is reconnected, not duplicated.
  calls.length = 0;
  handlers.saveMcpServer = () => ({});
  handlers.setMcpServerEnabled = () => ({});
  await connectCatalogConnector(
    connectorById('gmail'),
    '',
    { email: 'ME@gmail.com', password: 'abcdwxyzabcdwxyz' },
    { add: true }
  );
  assert.ok(!calls.some(([capability]) => capability === 'addMcpServer'));
  assert.equal(calls.find(([capability]) => capability === 'saveMcpServer')[1][0].originalName, 'gmail-2');
});

test('the Gmail detail lists both accounts by address; 연결 해제 on one removes only that server', async () => {
  const live = gmailPair();
  handlers = {
    mcpStatus: () => ({ servers: live }),
    removeMcpServer: () => ({ signIn: 'removed', revoked: false }),
  };
  calls.length = 0;
  const pane = await render(
    React.createElement(CategoryPanel, {
      category: 'connectors',
      context: panelContext({ data: { mcp: { servers: live }, plugins: { plugins: [] }, __loadedSections: ['mcp'] } }),
    })
  );
  await click(rowOf(pane.host, 'gmail').querySelector('button'));
  const dialog = document.body.querySelector('[data-extension-dialog="connector"]');
  assert.match(dialog.textContent, /work@example\.com/);
  assert.match(dialog.textContent, /me@gmail\.com/);
  assert.ok(dialog.querySelector('[aria-label="Add account"]'));
  assert.equal(button(dialog, 'Add another account'), undefined, 'Gmail adds by app password only');
  assert.equal(button(dialog, 'Disconnect'), undefined, 'Disconnect lives in each row ⋯ menu');
  const menus = dialog.querySelectorAll('.extensions-item .row-overflow-trigger');
  assert.equal(menus.length, 2, 'one ⋯ menu per account');
  await act(async () => menus[1].dispatchEvent(new window.MouseEvent('click', { bubbles: true })));
  const items = [...document.body.querySelectorAll('.row-overflow-menu [role="menuitem"]')].map((node) =>
    node.textContent.trim()
  );
  assert.deepEqual(items, ['Change app password', 'Disconnect']);
  await click(
    [...document.body.querySelectorAll('.row-overflow-menu [role="menuitem"]')].find(
      (node) => node.textContent.trim() === 'Disconnect'
    )
  );
  assert.deepEqual(
    calls.filter(([name]) => name === 'run:removeMcpServer'),
    [['run:removeMcpServer', ['gmail-2']]]
  );
  await pane.unmount();
});

const gmailMultiAccount = () => [
  {
    name: 'gmail',
    connector: 'gmail',
    enabled: true,
    connected: true,
    status: 'connected',
    source: 'config',
    tools: [{ name: 'mcp__gmail__search_emails' }],
    accounts: [
      { name: 'gmail', email: 'me@gmail.com', appPassword: { account: 'me@gmail.com' } },
      { name: 'gmail-2', email: 'work@gmail.com', appPassword: { account: 'work@gmail.com' } },
      {
        name: 'gmail-3',
        email: '',
        appPassword: { account: 'team@gmail.com' },
        error: 'GMAIL_APP_PASSWORD_MISSING: x',
      },
    ],
  },
];

test('the multi-account Gmail detail has one ⋯ menu per account; disconnect removes only that account', async () => {
  const live = gmailMultiAccount();
  handlers = {
    mcpStatus: () => ({ servers: live }),
    removeMcpServer: () => ({ signIn: 'removed', revoked: false }),
  };
  calls.length = 0;
  const pane = await render(
    React.createElement(CategoryPanel, {
      category: 'connectors',
      context: panelContext({ data: { mcp: { servers: live }, plugins: { plugins: [] }, __loadedSections: ['mcp'] } }),
    })
  );
  await click(rowOf(pane.host, 'gmail').querySelector('button'));
  const dialog = document.body.querySelector('[data-extension-dialog="connector"]');
  for (const address of ['me@gmail.com', 'work@gmail.com', 'team@gmail.com'])
    assert.match(dialog.textContent, new RegExp(address));
  const menus = dialog.querySelectorAll('.extensions-item .row-overflow-trigger');
  assert.equal(menus.length, 3, 'one ⋯ menu per account');
  await act(async () => menus[1].dispatchEvent(new window.MouseEvent('click', { bubbles: true })));
  await click(
    [...document.body.querySelectorAll('.row-overflow-menu [role="menuitem"]')].find(
      (node) => node.textContent.trim() === 'Disconnect'
    )
  );
  assert.deepEqual(
    calls.filter(([name]) => name === 'run:removeMcpServer'),
    [['run:removeMcpServer', ['gmail-2']]],
    'only that account goes'
  );
  await pane.unmount();
});

const CLIENT_FILE = JSON.stringify({
  installed: { client_id: 'mine.apps.googleusercontent.com', client_secret: 'GOCSPX-mine' },
});

test('without the built-in Google client a second account asks for a key first and is created on it', async () => {
  const live = [
    {
      name: 'google-calendar',
      connector: 'google-calendar',
      enabled: true,
      connected: true,
      status: 'connected',
      source: 'config',
      ownClient: true,
      oauth: { signedIn: true, account: 'me@example.com' },
    },
  ];
  calls.length = 0;
  handlers = {
    mcpStatus: () => ({ servers: live, googleClient: false }),
    getMcpServerConfig: () => ({ oauthClientId: 'mine.apps.googleusercontent.com' }),
    signOutMcpServer: () => ({}),
    saveMcpServer: () => ({}),
    addConnectorAccount: (input) => {
      live.push({
        name: 'google-calendar-2',
        connector: input.connector,
        enabled: true,
        authRequired: true,
        ownClient: true,
      });
      return { name: 'google-calendar', account: 'google-calendar-2' };
    },
    beginMcpOAuthLogin: () => ({ flowId: 'k1', state: 'pending', url: 'https://accounts.google.com/x' }),
    getMcpOAuthLoginStatus: () => ({ flowId: 'k1', state: 'pending' }),
    cancelMcpOAuthLogin: () => ({ state: 'cancelled' }),
  };
  const pane = await render(
    React.createElement(CategoryPanel, {
      category: 'connectors',
      context: panelContext({
        data: { mcp: { servers: live, googleClient: false }, plugins: { plugins: [] }, __loadedSections: ['mcp'] },
      }),
    })
  );
  await click(rowOf(pane.host, 'google-calendar').querySelector('.extensions-row-open'));
  const detail = document.body.querySelector('[data-extension-dialog="connector"]');
  assert.doesNotMatch(detail.textContent, /no built-in Google sign-in/, 'the connected account needs no note');
  await click(detail.querySelector('[aria-label="Add account"]'));
  await settle();
  const keyDialog = document.body.querySelector('[data-extension-dialog="connector-key"]');
  assert.ok(keyDialog, 'the own-key dialog opens instead of a doomed sign-in');
  assert.ok(!calls.some(([capability]) => ['addConnectorAccount', 'beginMcpOAuthLogin'].includes(capability)));

  // The downloaded client file is picked: the dialog applies it at once.
  const picker = keyDialog.querySelector('input[type="file"]');
  Object.defineProperty(picker, 'files', { configurable: true, value: [{ text: async () => CLIENT_FILE }] });
  await act(async () => picker.dispatchEvent(new window.Event('change', { bubbles: true })));
  await settle(30);
  const added = calls.filter(([capability]) => capability === 'addConnectorAccount').map(([, args]) => args[0]);
  const second = added.find((input) => input.connector === 'google-calendar');
  assert.equal(second.oauthClientId, 'mine.apps.googleusercontent.com');
  assert.ok(
    !calls.some(([capability]) => ['signOutMcpServer', 'saveMcpServer'].includes(capability)),
    'the existing account is left as it is'
  );
  assert.deepEqual(calls.find(([capability]) => capability === 'beginMcpOAuthLogin')[1], ['google-calendar-2']);
  cancelConnectorLogin('google-calendar-2');
  await pane.unmount();
});

test('a custom MCP server cannot take a connector account name; the refusal names the connector', async () => {
  const sent = [];
  const create = await render(
    React.createElement(McpEditorDialog, {
      busy: false,
      server: null,
      takenNames: ['gmail'],
      accountOwners: { 'gmail-2': 'Gmail' },
      onClose() {},
      onSave: (payload) => sent.push(payload),
    })
  );
  globalThis.FormData = window.FormData;
  document.querySelector('[name="mcp-name"]').value = 'gmail-2';
  document.querySelector('[name="mcp-command"]').value = 'example';
  await act(async () => {
    document.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
  });
  assert.deepEqual(sent, [], 'nothing is sent');
  assert.match(document.body.textContent, /The name "gmail-2" is used by a Gmail account\. Choose another name\./);
  assert.doesNotMatch(document.body.textContent, /already exists/);
  await create.unmount();
});

test('an API-key or connection-string connector adds an account through its credential dialog', async () => {
  const mk = (id) => ({
    name: id,
    connector: id,
    enabled: true,
    connected: true,
    status: 'connected',
    source: 'config',
    accounts: [{ name: id }],
  });
  const live = [mk('stripe'), mk('postgres')];
  handlers = {
    mcpStatus: () => ({ servers: live }),
    addConnectorAccount: (input) => ({ name: input.connector, account: `${input.connector}-2` }),
  };
  const pane = await render(
    React.createElement(CategoryPanel, {
      category: 'connectors',
      context: panelContext({ data: { mcp: { servers: live }, plugins: { plugins: [] }, __loadedSections: ['mcp'] } }),
    })
  );
  for (const [id, secret] of [
    ['stripe', 'rk_test_123'],
    ['postgres', 'postgres://u:p@h/db'],
  ]) {
    calls.length = 0;
    await click(rowOf(pane.host, id).querySelector('.extensions-row-open'));
    await click(document.body.querySelector('[data-extension-dialog="connector"] [aria-label="Add account"]'));
    await settle();
    assert.ok(!calls.some(([capability]) => capability === 'addConnectorAccount'), 'nothing is sent before the key');
    const sheet = document.body.querySelector('[data-extension-dialog="connector-key"]');
    assert.ok(sheet, `${id} opens its credential dialog`);
    const input = sheet.querySelector('[name="connector-key"]');
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
    await act(async () => {
      setter.call(input, secret);
      input.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
    globalThis.FormData = window.FormData;
    await act(async () => {
      sheet.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    });
    await settle(30);
    assert.deepEqual(calls.find(([capability]) => capability === 'addConnectorAccount')[1], [
      { connector: id, key: secret },
    ]);
    assert.equal(document.body.querySelector('[data-extension-dialog="connector-key"]'), null, 'the dialog closes');
  }
  await pane.unmount();
});

test('a rejected MCP server edit keeps the editor open with what was typed and shows the refusal', async () => {
  globalThis.FormData = window.FormData;
  const open = {
    mcp: (host) => click(host.querySelector('[data-extension-row="unitymcp"]')),
    connectors: async (host) => {
      await click(rowOf(host, 'unitymcp').querySelector('button'));
      await click(button(document.body, 'Advanced settings'));
    },
  };
  for (const category of ['mcp', 'connectors']) {
    const pane = await render(
      React.createElement(CategoryPanel, {
        category,
        context: panelContext({
          async run(capability) {
            if (capability === 'getMcpServerConfig')
              return { name: 'unitymcp', config: { type: 'stdio', command: 'unity' } };
            if (capability === 'saveMcpServer') throw new Error('MCP server command is not allowed.');
            return {};
          },
        }),
      })
    );
    await open[category](pane.host);
    const command = () => document.body.querySelector('[data-extension-dialog="mcp"] [name="mcp-command"]');
    command().value = 'unity --edited';
    await act(async () => {
      document.body
        .querySelector('form[data-extension-dialog="mcp"]')
        .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    });
    assert.equal(command()?.value, 'unity --edited', `${category}: the editor stays open with the edit`);
    // The host's uncoded refusal: the save that failed heads it in the editor, its text behind Show details.
    const notice = document.body.querySelector('[data-extension-dialog="mcp"] .error-notice');
    assert.match(
      notice.textContent,
      /Couldn't save the MCP server\./,
      `${category}: the refusal is shown in the editor`
    );
    await act(async () => notice.querySelector('[aria-expanded]').click());
    assert.match(notice.querySelector('.error-notice-details').textContent, /MCP server command is not allowed\./);
    await pane.unmount();
  }
});

test('a custom connector address that cannot sign in or be reached is told in the add dialog, never added', async () => {
  const { CustomConnectorDialog } = await import('./connector-dialogs.tsx');
  const { MCP_PROBE_NO_OAUTH, MCP_PROBE_TIMEOUT, MCP_PROBE_UNREACHABLE } = await import(
    '../../shared/mcp-error-codes.ts'
  );
  for (const [probe, sentence] of [
    // A server only slow to answer the probe is added; its row then tells its state.
    [{ auth: 'unreachable', error: 'timed out', errorCode: MCP_PROBE_TIMEOUT }, ''],
    [
      { auth: 'none', error: 'HTTP 401: no OAuth', errorCode: MCP_PROBE_NO_OAUTH },
      'The server requires authentication but does not support OAuth sign-in.',
    ],
    [
      { auth: 'unreachable', error: 'transport error: request failed', errorCode: MCP_PROBE_UNREACHABLE },
      'Could not reach the server. Check the address and try again.',
    ],
  ]) {
    const asked = [];
    let closed = false;
    const view = await render(
      React.createElement(CustomConnectorDialog, {
        taken: [],
        async run(capability, args) {
          asked.push([capability, args]);
          return capability === 'probeMcpServerAuth' ? probe : {};
        },
        onAdvanced() {},
        onGoogleKey() {},
        onClose() {
          closed = true;
        },
      })
    );
    const field = document.body.querySelector('[name="connector-source"]');
    // React DOM loaded before this DOM, so it reads typing from the focused field's keys, not `input` events.
    await act(async () => {
      field.dispatchEvent(new window.FocusEvent('focusin', { bubbles: true }));
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(
        field,
        'https://mcp.example.com/mcp'
      );
      field.dispatchEvent(new window.KeyboardEvent('keyup', { bubbles: true }));
    });
    await act(async () => {
      document.body
        .querySelector('form[data-extension-dialog="connector-add"]')
        .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    });
    if (!sentence) {
      assert.equal(asked[1]?.[0], 'addMcpServer');
      assert.equal(closed, true);
      await view.unmount();
      continue;
    }
    const notice = document.body.querySelector('[data-extension-dialog="connector-add"] .error-notice');
    assert.match(notice.textContent, new RegExp(sentence.replace(/[.]/g, '\\.')));
    assert.doesNotMatch(notice.textContent, /worktree-details/);
    assert.deepEqual(
      asked.map(([capability]) => capability),
      ['probeMcpServerAuth']
    );
    assert.equal(closed, false);
    await view.unmount();
  }
});
