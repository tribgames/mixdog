import assert from 'node:assert/strict';
import test, { beforeEach } from 'node:test';

import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'MutationObserver'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
globalThis.FormData = window.FormData;
globalThis.Event = window.Event;
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
// The core's `login:<flowId>` feed as the preload hands it to the window: pushed updates, a loss, and the read of
// what the connection holds of the feed (its last state, whether it was lost) that the window makes once it listens.
function loginFeed() {
  const updates = new Set();
  const losses = new Set();
  const feed = {
    held: { state: null, lost: false },
    readFails: false,
    sections: {
      subscribe() {
        return () => {};
      },
      async snapshot() {
        return { status: 'ready', epoch: 0, entries: [] };
      },
      subscribeLoginUpdated(listener) {
        updates.add(listener);
        return () => updates.delete(listener);
      },
      subscribeLoginFeedLost(listener) {
        losses.add(listener);
        return () => losses.delete(listener);
      },
      async loginFeed() {
        if (feed.readFails) throw new Error('The window lost its connection.');
        return structuredClone(feed.held);
      },
    },
    push(flowId, state) {
      for (const listener of [...updates]) listener({ flowId, state });
    },
    lose(flowId) {
      for (const listener of [...losses]) listener({ flowId });
    },
    reset() {
      feed.held = { state: null, lost: false };
      feed.readFails = false;
    },
  };
  return feed;
}
const feed = loginFeed();
beforeEach(() => feed.reset());
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {}, sections: feed.sections };

// react-dom reads the DOM capabilities once at load (text input events), so it loads after the test DOM exists.
const { createRoot } = await import('react-dom/client');
const { CategoryPanel } = await import('./capability-panels.tsx');

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
// Wait on the condition instead of a fixed delay (debounce and poll timers are real).
async function waitFor(condition, limitMs = 5000) {
  for (let waited = 0; !condition() && waited < limitMs; waited += 20) await act(async () => sleep(20));
}

function server(overrides = {}) {
  return {
    name: 'cloudflare',
    enabled: true,
    config: { type: 'http', url: 'https://mcp.cloudflare.com/mcp' },
    ...overrides,
  };
}

async function mountMcp({
  servers,
  run,
  createOpen = false,
  refreshExtensions = async () => {},
  closeCreate,
  category = 'mcp',
}) {
  const host = document.body.appendChild(document.createElement('main'));
  const root = createRoot(host);
  await act(async () =>
    root.render(
      React.createElement(CategoryPanel, {
        category,
        context: {
          api: {},
          data: { mcp: { servers }, __loadedSections: ['mcp'] },
          snapshot: null,
          pending: '',
          run,
          refreshExtensions,
          async route() {},
          async setFast() {},
          confirm() {},
          notice() {},
          updaterState: { status: 'disabled' },
          async checkDesktopUpdate() {},
          async installDesktopUpdate() {},
          createOpen,
          closeCreate,
        },
      })
    )
  );
  return {
    async cleanup() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

const mcpDialog = () => document.querySelector('[data-extension-dialog="mcp"]');
const signInDialog = () => document.querySelector('.mx-dialog-card:not([data-extension-dialog])');
const pressConnect = () => act(async () => mcpDialog().querySelector('.extensions-item .mx-button').click());

function actionLabels() {
  return [...mcpDialog().querySelectorAll('.extensions-item .mx-button')].map((button) => button.textContent);
}

async function openEditor(name) {
  await act(async () => {
    document.querySelector(`[data-extension-row="${name}"]`).click();
  });
}

function setInput(input, value) {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
  setter.call(input, value);
  input.dispatchEvent(new window.Event('input', { bubbles: true }));
}

test('a sign-in required server connects through the login wait dialog and refreshes when done', async (t) => {
  const calls = [];
  let refreshed = 0;
  const view = await mountMcp({
    servers: [server({ authRequired: true, status: 'sign-in required' })],
    refreshExtensions: async () => {
      refreshed += 1;
    },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'getMcpServerConfig') return { name: 'cloudflare', config: server().config };
      if (capability === 'beginMcpOAuthLogin') return { flowId: 'f1', state: 'pending', url: 'https://auth.test/x' };
    },
  });
  try {
    assert.equal(
      document.querySelector('[data-extension-row="cloudflare"] .sidebar-resource-tag').textContent,
      'Sign-in required'
    );
    await openEditor('cloudflare');
    assert.equal(document.querySelector('.extensions-status').textContent, 'Sign-in required');
    assert.deepEqual(actionLabels(), ['Connect']);
    await pressConnect();
    assert.deepEqual(calls.at(-1), ['beginMcpOAuthLogin', ['cloudflare']]);
    const dialog = signInDialog();
    assert.equal(dialog.querySelector('h2').textContent, 'Sign in');
    assert.equal(dialog.querySelector('header p'), null, 'no subtitle under the title');
    assert.equal(dialog.querySelector('.mixdog-settings__row-title').textContent, 'auth.test', 'host only');
    assert.equal(dialog.querySelector('.mixdog-settings__row-desc').textContent, 'Sign in in the browser · Waiting…');
    assert.ok(dialog.querySelector('[aria-label="Open again"]'));
    assert.ok(dialog.querySelector('[aria-label="Copy link"]'));
    assert.match(dialog.querySelector('[role="status"]').textContent, /Waiting…/);
    assert.equal(dialog.querySelector('textarea'), null, 'no manual URL box');
    assert.equal(dialog.querySelector('input[name="code"]'), null, 'a local client has no paste field');
    const written = [];
    Object.defineProperty(window.navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async (text) => written.push(text) },
    });
    holdTimers(t);
    await act(async () => {
      dialog.querySelector('[aria-label="Copy link"]').click();
    });
    assert.deepEqual(written, ['https://auth.test/x']);
    assert.ok(dialog.querySelector('[aria-label="Copied"]'), 'copy feedback');
    t.mock.timers.reset();
    // The browser sign-in finishes: the core pushes the flow's completed status on its feed.
    await act(async () => feed.push('f1', { flowId: 'f1', state: 'complete' }));
    await waitFor(() => signInDialog() === null);
    assert.equal(refreshed, 1, 'MCP data re-reads once the login completed');
    assert.equal(signInDialog(), null);
  } finally {
    await view.cleanup();
  }
});

test('closing the login wait dialog cancels the flow', async () => {
  const calls = [];
  const view = await mountMcp({
    servers: [server({ authRequired: true })],
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'getMcpServerConfig') return { name: 'cloudflare', config: server().config };
      if (capability === 'beginMcpOAuthLogin') return { flowId: 'f2', state: 'pending', url: 'https://auth.test/x' };
      if (capability === 'getMcpOAuthLoginStatus') return { flowId: 'f2', state: 'pending' };
    },
  });
  try {
    await openEditor('cloudflare');
    await pressConnect();
    await act(async () => {
      signInDialog()?.querySelector('[aria-label="Close OAuth login"]').click();
    });
    assert.equal(signInDialog(), null);
    assert.deepEqual(calls.at(-1), ['cancelMcpOAuthLogin', ['f2']]);
  } finally {
    await view.cleanup();
  }
});

test('a failed login shows its error in the wait dialog', async () => {
  const view = await mountMcp({
    servers: [server({ authRequired: true })],
    async run(capability) {
      if (capability === 'getMcpServerConfig') return { name: 'cloudflare', config: server().config };
      if (capability === 'beginMcpOAuthLogin') return { flowId: 'f3', state: 'pending' };
    },
  });
  try {
    await openEditor('cloudflare');
    await pressConnect();
    await act(async () => feed.push('f3', { flowId: 'f3', state: 'failed', error: 'access_denied' }));
    await waitFor(() => /Failed/.test(signInDialog()?.querySelector('[role="status"]')?.textContent ?? ''));
    const dialog = signInDialog();
    assert.ok(dialog, 'the dialog stays open on failure');
    assert.match(dialog.querySelector('[role="status"]').textContent, /Failed/);
    // The flow's raw error sits behind the notice's Show details.
    const notice = dialog.querySelector('.error-notice');
    await act(async () => notice.querySelector('[aria-expanded]').click());
    assert.match(notice.querySelector('.error-notice-details').textContent, /access_denied/);
  } finally {
    await view.cleanup();
  }
});

test('after a lost feed the wait dialog follows the host until the actual sign-in completes', async (t) => {
  let reads = 0;
  let refreshed = 0;
  const view = await mountMcp({
    servers: [server({ authRequired: true })],
    refreshExtensions: async () => {
      refreshed += 1;
    },
    async run(capability, args) {
      if (capability === 'getMcpServerConfig') return { name: 'cloudflare', config: server().config };
      if (capability === 'beginMcpOAuthLogin')
        return { flowId: 'recover', state: 'pending', url: 'https://auth.test/x' };
      if (capability === 'getMcpOAuthLoginStatus') {
        assert.deepEqual(args, ['recover']);
        reads += 1;
        return { flowId: 'recover', state: reads === 1 ? 'pending' : 'complete' };
      }
    },
  });
  try {
    await openEditor('cloudflare');
    await pressConnect();
    holdTimers(t);
    await act(async () => feed.lose('recover'));
    const dialog = signInDialog();
    assert.ok(dialog);
    assert.match(dialog.querySelector('[role="status"]').textContent, /Waiting…/);
    assert.equal(dialog.querySelector('.mixdog-settings__row-title').textContent, 'auth.test');
    assert.equal(reads, 1, 'the status is read at once');
    await act(async () => t.mock.timers.tick(500));
    assert.equal(signInDialog(), null);
    assert.equal(refreshed, 1);
  } finally {
    await view.cleanup();
  }
});

for (const timing of ['retained', 'while polling']) {
  test(`feed loss preserves a matching terminal outcome (${timing})`, async () => {
    let finishRead;
    let refreshed = 0;
    if (timing === 'retained') {
      feed.held = { lost: true, state: { flowId: 'terminal', state: 'complete' } };
    }
    const view = await mountMcp({
      servers: [server({ authRequired: true })],
      refreshExtensions: async () => {
        refreshed += 1;
      },
      async run(capability) {
        if (capability === 'getMcpServerConfig') return { name: 'cloudflare', config: server().config };
        if (capability === 'beginMcpOAuthLogin') return { flowId: 'terminal', state: 'pending' };
        if (capability === 'getMcpOAuthLoginStatus') {
          return new Promise((resolve) => {
            finishRead = resolve;
          });
        }
      },
    });
    try {
      await openEditor('cloudflare');
      await pressConnect();
      if (timing === 'while polling') {
        await act(async () => feed.lose('terminal'));
        assert.ok(finishRead, 'a status read is outstanding');
        await act(async () => feed.push('other', { flowId: 'other', state: 'complete' }));
        assert.ok(signInDialog());
        await act(async () => {
          feed.push('terminal', { flowId: 'terminal', state: 'complete' });
          finishRead({ flowId: 'terminal', state: 'pending' });
        });
      }
      assert.equal(signInDialog(), null);
      assert.equal(refreshed, 1);
    } finally {
      await view.cleanup();
    }
  });
}

// If neither the feed nor a direct status read works, the wait dialog shows the status-failure notice.
const feedFailures = {
  'the feed was lost while the dialog waits': {
    flowId: 'f5',
    before: () => {},
    after: () => act(async () => feed.lose('f5')),
  },
  'the feed was already lost when the dialog started to listen': {
    flowId: 'f6',
    before: () => {
      feed.held = { state: null, lost: true };
    },
    after: async () => {},
  },
  'the connection could not be asked for the feed': {
    flowId: 'f7',
    before: () => {
      feed.readFails = true;
    },
    after: async () => {},
  },
};

for (const [name, failure] of Object.entries(feedFailures)) {
  test(`the wait dialog shows the status-failure notice when ${name}`, async () => {
    failure.before();
    const view = await mountMcp({
      servers: [server({ authRequired: true })],
      async run(capability) {
        if (capability === 'getMcpServerConfig') return { name: 'cloudflare', config: server().config };
        if (capability === 'beginMcpOAuthLogin')
          return { flowId: failure.flowId, state: 'pending', url: 'https://auth.test/x' };
      },
    });
    try {
      await openEditor('cloudflare');
      await pressConnect();
      await failure.after();
      const dialog = signInDialog();
      assert.ok(dialog, 'the dialog stays open so the sign-in can be cancelled or pasted');
      assert.match(dialog.textContent, /OAuth status could not be checked\./);
    } finally {
      await view.cleanup();
    }
  });
}

test('a status the feed delivered before the dialog listened completes the sign-in', async () => {
  let refreshed = 0;
  feed.held = { state: { flowId: 'f10', state: 'complete' }, lost: false };
  const view = await mountMcp({
    servers: [server({ authRequired: true })],
    refreshExtensions: async () => {
      refreshed += 1;
    },
    async run(capability) {
      if (capability === 'getMcpServerConfig') return { name: 'cloudflare', config: server().config };
      if (capability === 'beginMcpOAuthLogin') return { flowId: 'f10', state: 'pending', url: 'https://auth.test/x' };
    },
  });
  try {
    await openEditor('cloudflare');
    await pressConnect();
    await waitFor(() => signInDialog() === null);
    assert.equal(refreshed, 1);
  } finally {
    await view.cleanup();
  }
});

test('a signed-in server offers Reconnect and Disconnect, Disconnect signs out', async () => {
  const calls = [];
  const view = await mountMcp({
    servers: [server({ connected: true, status: 'connected', oauth: { signedIn: true } })],
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'getMcpServerConfig') return { name: 'cloudflare', config: server().config };
    },
  });
  try {
    await openEditor('cloudflare');
    assert.deepEqual(actionLabels(), ['Reconnect', 'Disconnect']);
    const disconnect = mcpDialog().querySelector('.extensions-item .is-quiet-danger');
    await act(async () => disconnect.click());
    assert.deepEqual(calls.at(-1), ['signOutMcpServer', ['cloudflare']]);
  } finally {
    await view.cleanup();
  }
});

// A client away from the host: a remote device, or an SSH server window.
const awayVariants = {
  remote: () => {
    window.mixdogRemoteServer = 'https://host.test';
    return () => {
      delete window.mixdogRemoteServer;
    };
  },
  ssh: () => {
    window.mixdogDesktop.connection = { kind: 'ssh' };
    return () => {
      delete window.mixdogDesktop.connection;
    };
  },
};

for (const [variant, enter] of Object.entries(awayVariants)) {
  test(`away from the host (${variant}) signs in on this device and pastes the final redirect back`, async (t) => {
    const { setRemoteHostOpenAccess } = await import('../remote-host-access.ts');
    const leave = enter();
    setRemoteHostOpenAccess(true);
    const opened = [];
    window.mixdogDesktop.openExternal = async (url) => {
      opened.push(url);
    };
    const calls = [];
    let refreshed = 0;
    const view = await mountMcp({
      servers: [server({ authRequired: true, status: 'sign-in required' })],
      refreshExtensions: async () => {
        refreshed += 1;
      },
      async run(capability, args) {
        calls.push([capability, args]);
        if (capability === 'getMcpServerConfig') return { name: 'cloudflare', config: server().config };
        if (capability === 'beginMcpOAuthLogin') return { flowId: 'f9', state: 'pending', url: 'https://auth.test/x' };
        if (capability === 'completeMcpOAuthLogin') {
          if (args[1] === 'nonsense') {
            throw Object.assign(
              new Error(
                'The pasted sign-in URL is invalid. Paste the full address the browser was redirected to after signing in.'
              ),
              { code: 'MCP_INVALID_CALLBACK' }
            );
          }
          return { flowId: 'f9', state: 'complete' };
        }
      },
    });
    try {
      await openEditor('cloudflare');
      assert.deepEqual(actionLabels(), ['Connect']);
      assert.doesNotMatch(mcpDialog().textContent, /Manage on the host computer/);
      await pressConnect();
      assert.deepEqual(calls.at(-1), ['beginMcpOAuthLogin', ['cloudflare', { openBrowser: false }]]);
      assert.deepEqual(opened, ['https://auth.test/x'], 'the sign-in page opens on this device');
      const dialog = signInDialog();
      assert.equal(dialog.querySelector('h2').textContent, 'Sign in');
      assert.equal(dialog.querySelector('.mixdog-settings__row-title').textContent, 'auth.test');
      assert.match(
        dialog.querySelector('.mx-row.is-wide .mixdog-settings__row-title').textContent,
        /Sign-in redirect URL or code/
      );
      assert.equal(dialog.querySelector('input[name="code"]').placeholder, 'Paste the final redirect URL or code');
      assert.ok(dialog.querySelector('[aria-label="Open again"]'));
      // The first pushed status omits the sign-in url; then the feed is lost.
      await act(async () => feed.push('f9', { flowId: 'f9', state: 'pending' }));
      assert.equal(
        dialog.querySelector('.mixdog-settings__row-title').textContent,
        'auth.test',
        'a status without url keeps the link'
      );
      assert.ok(dialog.querySelector('[aria-label="Open again"]'));
      assert.doesNotMatch(dialog.textContent, /OAuth status could not be checked\./);
      // The status it then reads every 500 ms is not read again while the timers are held.
      holdTimers(t);
      await act(async () => feed.lose('f9'));
      assert.match(dialog.textContent, /OAuth status could not be checked\./);
      const paste = dialog.querySelector('input[name="code"]');
      assert.ok(paste);
      await act(async () => setInput(paste, 'nonsense'));
      await act(async () => {
        dialog.requestSubmit();
      });
      assert.deepEqual(calls.at(-1), ['completeMcpOAuthLogin', ['f9', 'nonsense']]);
      const afterPaste = signInDialog().textContent;
      assert.match(
        document.querySelector('.mx-row .error-notice-copy').textContent,
        /^Invalid sign-in address\. Paste the full address you were redirected to after signing in\.$/,
        'the runtime error maps to the friendly sentence'
      );
      assert.equal(
        document.querySelector('input[name="code"]').getAttribute('aria-invalid'),
        'true',
        'the field is marked invalid'
      );
      assert.match(afterPaste, /OAuth status could not be checked\./, 'the status error is its own notice');
      assert.equal(refreshed, 0, 'an invalid paste keeps the dialog open');
      await act(async () =>
        setInput(document.querySelector('input[name="code"]'), 'http://127.0.0.1:1/cb?code=a&state=b')
      );
      await act(async () => {
        signInDialog().requestSubmit();
      });
      t.mock.timers.reset();
      await waitFor(() => calls.filter(([capability]) => capability === 'completeMcpOAuthLogin').length === 2);
      assert.deepEqual(calls.filter(([capability]) => capability === 'completeMcpOAuthLogin').at(-1), [
        'completeMcpOAuthLogin',
        ['f9', 'http://127.0.0.1:1/cb?code=a&state=b'],
      ]);
      assert.equal(refreshed, 1);
      assert.equal(signInDialog(), null);
    } finally {
      await view.cleanup();
      leave();
      delete window.mixdogDesktop.openExternal;
      setRemoteHostOpenAccess(false);
    }
  });
}

test('no sign-in actions for stdio, disabled or credentialed servers', async () => {
  const view = await mountMcp({
    servers: [
      { name: 'local', enabled: true, authRequired: true, config: { type: 'stdio', command: 'x' } },
      server({ name: 'off', enabled: false, authRequired: true }),
      server({
        name: 'keyed',
        authRequired: true,
        config: { type: 'http', url: 'https://k.test/mcp', bearer_token_env_var: 'TOKEN' },
      }),
    ],
    async run(capability, args) {
      if (capability === 'getMcpServerConfig') {
        const row = { local: 'local', off: 'off', keyed: 'keyed' };
        assert.ok(row[args[0]]);
        const configs = {
          local: { type: 'stdio', command: 'x' },
          keyed: { type: 'http', url: 'https://k.test/mcp', bearer_token_env_var: 'TOKEN' },
        };
        return { name: args[0], config: configs[args[0]] ?? server().config };
      }
    },
  });
  try {
    for (const name of ['local', 'off', 'keyed']) {
      await openEditor(name);
      assert.deepEqual(actionLabels(), [], name);
      await act(async () => {
        mcpDialog().querySelector('.mx-dialog-head button[aria-label="Close"]').click();
      });
    }
  } finally {
    await view.cleanup();
  }
});

async function chooseHttp() {
  const button = [...mcpDialog().querySelectorAll('[role="radio"]')].find((entry) =>
    /Streamable HTTP/.test(entry.textContent)
  );
  await act(async () => button.click());
}

/** The page's timeouts wait for `t.mock.timers`. */
function holdTimers(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(window, 'setTimeout', (...args) => globalThis.setTimeout(...args));
  t.mock.method(window, 'clearTimeout', (id) => globalThis.clearTimeout(id));
}

test('the add dialog probes the URL, offers Connect for OAuth servers and saves before signing in', async (t) => {
  const calls = [];
  let closed = 0;
  const view = await mountMcp({
    servers: [],
    createOpen: true,
    closeCreate() {
      closed += 1;
    },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'probeMcpServerAuth') return { auth: 'oauth' };
      if (capability === 'addMcpServer') return { name: args[0].name };
      if (capability === 'beginMcpOAuthLogin') return { flowId: 'f4', state: 'pending' };
      if (capability === 'getMcpOAuthLoginStatus') return { flowId: 'f4', state: 'pending' };
    },
  });
  try {
    await chooseHttp();
    assert.deepEqual(
      [...mcpDialog().querySelectorAll('[role="radio"]')].map((tab) => [
        tab.textContent,
        tab.getAttribute('aria-checked'),
        tab.querySelectorAll('svg').length,
      ]),
      [
        ['stdio', 'false', 0],
        ['Streamable HTTP', 'true', 0],
      ],
      'the chosen one itself shows the transport, with no check'
    );
    document.querySelector('[name="mcp-name"]').value = 'cloudflare';
    const url = document.querySelector('[name="mcp-url"]');
    holdTimers(t);
    await act(async () => setInput(url, 'https://mcp.cloudflare.com/mcp'));
    assert.equal(document.querySelector('[data-mcp-oauth-probe]'), null, 'waits for typing to stop');
    await act(async () => t.mock.timers.tick(500));
    t.mock.timers.reset();
    await waitFor(() => calls.length > 0 && document.querySelector('[data-mcp-oauth-probe]'));
    assert.deepEqual(calls[0], ['probeMcpServerAuth', [{ type: 'http', url: 'https://mcp.cloudflare.com/mcp' }]]);
    const card = document.querySelector('[data-mcp-oauth-probe]');
    assert.ok(card);
    assert.match(card.textContent, /Connection/);
    assert.match(card.querySelector('.mx-chip').textContent, /Sign-in required/);
    assert.equal(card.querySelector('.mx-button').textContent, 'Connect');
    await act(async () => {
      card.querySelector('.mx-button').click();
    });
    await waitFor(() => calls.some(([capability]) => capability === 'beginMcpOAuthLogin'));
    assert.deepEqual(
      calls.slice(1).map(([capability]) => capability),
      ['addMcpServer', 'beginMcpOAuthLogin']
    );
    assert.equal(calls[1][1][0].url, 'https://mcp.cloudflare.com/mcp');
    assert.deepEqual(calls[2][1], ['cloudflare']);
    assert.equal(closed, 1);
    assert.equal(signInDialog()?.querySelector('h2').textContent, 'Sign in');
  } finally {
    await view.cleanup();
  }
});
