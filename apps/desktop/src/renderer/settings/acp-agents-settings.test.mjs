import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom, toolModulesSource } from '../test-support/test-dom.mjs';

const modules = toolModulesSource();

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Event', 'FormData', 'history'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
// The core's `login:<flowId>` feed as the window receives it, and the pages the window opened.
const loginListeners = new Set();
const pushLogin = (flowId, state) => {
  for (const listener of [...loginListeners]) listener({ flowId, state });
};
const opened = [];
window.mixdogDesktop = {
  setTitleBarDimmed() {},
  rendererDiagnostic() {},
  openExternal: async (url) => void opened.push(url),
  sections: {
    ...modules.sections,
    subscribeLoginUpdated(listener) {
      loginListeners.add(listener);
      return () => loginListeners.delete(listener);
    },
    subscribeLoginFeedLost: () => () => undefined,
    loginFeed: async () => ({ state: null, lost: false }),
  },
};

const { AcpProviders } = await import('./acp-agents.tsx');
const { SettingsConfirmDialog } = await import('./capability-controls.tsx');

// The core's `acpAgents` value (mixdog-acp agents.rs `status`).
const agent = (state, extra = {}) => ({
  id: 'antigravity',
  label: 'Antigravity',
  provider: 'acp-antigravity',
  command: 'agy',
  minimumVersion: '1.5.1',
  state,
  version: null,
  message: null,
  models: [{ id: 'm', name: 'Model' }],
  lastError: null,
  canInstall: false,
  canSignIn: false,
  ...extra,
});
const acpAgents = (enabled, ...agents) => ({ enabled, agents });

/** The panel over a core that holds `value`; `run` answers the panel's commands, `invoke` its direct calls. */
function context(value, { run = async () => ({}), invoke = async () => ({ value: null }), confirm = () => {} } = {}) {
  const toolModules = {
    webSearch: { enabled: true },
    memory: { enabled: true, installed: true },
    git: { enabled: true, installed: true },
    office: { enabled: true, installed: true },
    tidy: { enabled: true, installed: true },
    acpAgents: value,
  };
  modules.publish(toolModules);
  const read = (capability) => {
    if (capability === 'getTidyEngineStatus') {
      return { ok: true, value: { toolsDir: '/tools', core: [], engines: [], installing: null } };
    }
    return { ok: true, value: capability === 'getToolModuleSettings' ? toolModules : null };
  };
  return {
    api: {
      readCapabilities: async (requests) => requests.map(({ capability }) => read(capability)),
      invokeCapability: async (request) =>
        request.capability === 'installBuiltinFeature' ? invoke(request) : { value: read(request.capability).value },
      readSettings: async () => ({ browserControl: false, computerControl: false }),
      gitCliStatus: async () => ({ installed: true }),
    },
    data: { toolModules, voice: { enabled: false, installed: false } },
    snapshot: null,
    pending: '',
    run,
    async route() {},
    async setFast() {},
    confirm,
    notice() {},
    updaterState: { status: 'disabled' },
    async checkDesktopUpdate() {},
    async installDesktopUpdate() {},
  };
}

async function mount(t, value, handlers) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const render = (next) => act(async () => root.render(React.createElement(AcpProviders, context(next, handlers))));
  await render(value);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return render;
}

/** The Antigravity ACP section among the providers. */
const dialog = () => document.querySelector('[data-acp-agents]');
const agentRow = (id = 'antigravity') => dialog().querySelector(`[data-acp-agent="${id}"]`);
const words = (row) => [row.querySelector('.mx-chip').textContent, row.querySelector('small').textContent];
/** A signed-in agent's row: the provider account card, with its one account's name, marks, usage rows and actions. */
const card = (row) => ({
  title: row.querySelector('.provider-accounts-heading b')?.textContent ?? null,
  account: row.querySelector('.provider-account-name b')?.textContent ?? null,
  renamed: Boolean(row.querySelector('button.provider-account-name')),
  marks: [...row.querySelectorAll('.provider-account-title .mx-chip')].map((node) => node.textContent),
  usage: [...row.querySelectorAll('.provider-account-usage > span')].map((node) => [
    node.querySelector('small').textContent,
    node.querySelector('b').textContent,
  ]),
  actions: [...row.querySelectorAll('.settings-resource-actions button')].map((node) => node.textContent),
});
const signedIn = {
  title: 'Antigravity ACP',
  account: 'Account 1',
  renamed: false,
  marks: ['In use'],
  usage: [],
  actions: [],
};
const fault = (row) =>
  row.querySelector('.extensions-item-fault')?.textContent ??
  row.querySelector('.error-notice-copy span')?.textContent ??
  '';
const button = (root, text) => [...root.querySelectorAll('button')].find((node) => node.textContent === text);

test('a delayed usage refresh does not re-enable ACP after it is turned off or while signing in', async (t) => {
  const calls = [];
  const pendingDisable = Promise.withResolvers();
  let nextRead = () => pendingDisable.promise;
  window.mixdogDesktop.readCapabilities = async (requests) => {
    await nextRead();
    return requests.map(() => ({ ok: true, value: { rows: [] } }));
  };
  t.after(() => delete window.mixdogDesktop.readCapabilities);

  const render = await mount(t, acpAgents(true, agent('ready', { version: '1.5.15', canSignIn: true })), {
    run: async (capability, args) => {
      calls.push([capability, args]);
      if (capability === 'beginOAuthProviderLogin') {
        return { flowId: 'f-race', provider: 'acp-antigravity', url: null, state: 'pending' };
      }
      return {};
    },
  });

  // Start usage refresh, then disable ACP before it resolves: unmounted card must not re-enable ACP.
  const refresh = agentRow().querySelector('button[aria-label="Refresh usage"]');
  await act(async () => refresh.click());
  await render(acpAgents(false, agent('off')));
  await act(async () => {
    pendingDisable.resolve();
    await Promise.resolve();
  });
  assert.deepEqual(calls, []);

  // Re-enable and start another refresh, then start signing in before it resolves: must not run Check again during sign-in.
  const pendingSignIn = Promise.withResolvers();
  nextRead = () => pendingSignIn.promise;
  await render(acpAgents(true, agent('ready', { version: '1.5.15', canSignIn: true })));
  await act(async () => agentRow().querySelector('button[aria-label="Refresh usage"]').click());
  await act(async () => agentRow().querySelector('button[aria-label="Sign in with another account"]').click());
  await act(async () => {
    pendingSignIn.resolve();
    await Promise.resolve();
  });
  assert.deepEqual(calls, [['beginOAuthProviderLogin', ['acp-antigravity']]]);
});

test('Install and Update run the core install, show its progress, and a failure beside a Retry', async (t) => {
  const installs = [];
  let answer = Promise.withResolvers();
  const render = await mount(t, acpAgents(true, agent('notInstalled', { canInstall: true })), {
    invoke: (request) => {
      installs.push(request);
      return answer.promise;
    },
  });
  assert.deepEqual(words(agentRow()), ['Not installed', 'Antigravity is not installed.']);
  await act(async () => button(agentRow(), 'Install').click());
  assert.deepEqual(installs, [{ capability: 'installBuiltinFeature', args: ['acpAgents'] }]);
  assert.equal(button(agentRow(), 'Install').disabled, true);
  // The core's progress is the agent's state.
  await render(acpAgents(true, agent('installing', { canInstall: true })));
  assert.deepEqual(words(agentRow()), ['Installing…', 'Downloading and installing Antigravity.']);
  assert.ok(agentRow().querySelector('[role="progressbar"]'));

  const failed = acpAgents(
    true,
    agent('notInstalled', { canInstall: true, lastError: { action: 'install', message: 'Download failed: 503' } })
  );
  await render(failed);
  await act(async () => answer.reject(new Error('Antigravity could not be installed: Download failed: 503')));
  assert.equal(fault(agentRow()), 'Install failed: Download failed: 503');
  assert.ok(button(agentRow(), 'Retry'));
  // The core's answer is the failure the row already says: it is said once.
  assert.equal(dialog().textContent.split('Download failed: 503').length - 1, 1);

  // A failure no agent says shows under the section, and goes with the agents it was about when they are switched off.
  answer = Promise.withResolvers();
  await act(async () => button(agentRow(), 'Retry').click());
  await render(acpAgents(true, agent('notInstalled', { canInstall: true })));
  await act(async () => answer.reject(new Error('The setting could not be written.')));
  assert.match(dialog().textContent, /The setting could not be written\./);
  await render(acpAgents(false, agent('off')));
  await render(acpAgents(true, agent('notInstalled', { canInstall: true })));
  assert.doesNotMatch(dialog().textContent, /could not be written/);
  assert.equal(installs.length, 2);

  answer = Promise.withResolvers();
  await render(acpAgents(true, agent('versionTooOld', { canInstall: true, version: '1.3.3' })));
  await act(async () => button(agentRow(), 'Update').click());
  assert.equal(installs.length, 3);
  await render(acpAgents(true, agent('updating', { canInstall: true, version: '1.3.3' })));
  assert.deepEqual(words(agentRow()), ['Updating…', 'Updating Antigravity to the newest version.']);
  await act(async () =>
    answer.resolve({ value: { acpAgents: acpAgents(true, agent('ready', { version: '1.5.15' })) } })
  );
  await render(acpAgents(true, agent('ready', { version: '1.5.15', canInstall: true })));
  assert.deepEqual(card(agentRow()), signedIn);
  assert.equal(fault(agentRow()), '');
});

// The two shipped presets (mixdog-acp preset.rs `builtin`), both labelled "Antigravity": Google's ACP server for
// Gemini, whose sign-in page the window opens and whose redirect address a browser elsewhere pastes, and the agy CLI
// for the rest, whose sign-in is agy's own and opens the browser itself (on Windows and macOS).
const official = (state, extra = {}) =>
  agent(state, { minimumVersion: '1.5.2', loginTakesRedirect: true, sharesExternalSignIn: false, ...extra });
const cli = (state, extra = {}) =>
  agent(state, { id: 'antigravity-cli', provider: 'acp-antigravity-cli', loginOpensBrowser: true, ...extra });

/** The core's sign-in flows as the window starts them: each `beginOAuthProviderLogin` opens the next numbered flow. */
function signInCore() {
  const calls = [];
  let flow = 0;
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return capability === 'beginOAuthProviderLogin'
      ? { flowId: `fs${++flow}`, provider: args[0], url: null, state: 'pending' }
      : {};
  };
  return { calls, run, begun: () => calls.filter(([capability]) => capability === 'beginOAuthProviderLogin') };
}
const signInDialog = () => document.querySelector('.mx-dialog-card');
/** The dialog's step as the user reads it: its counter (none for a single step) and what it signs in to. */
const signInStep = () => {
  const dialog = signInDialog();
  return [
    dialog.querySelector('.mx-chip')?.textContent ?? null,
    dialog.querySelector('.mixdog-settings__row-title').textContent,
  ];
};
const waitLine = () => signInDialog().querySelector('[role="status"]').textContent;
const consentPage = 'https://accounts.google.com/o/oauth2/auth?client=acp';
const cliPage = 'https://antigravity.example/cli-login';

test('one Sign in walks the signed-out presets as numbered steps of one dialog, Gemini first, and closes after the last', async (t) => {
  const core = signInCore();
  await mount(t, acpAgents(true, official('signedOut', { canSignIn: true }), cli('signedOut', { canSignIn: true })), {
    run: core.run,
  });
  const before = opened.length;
  await act(async () => button(agentRow(), 'Connect').click());
  assert.deepEqual(core.begun(), [['beginOAuthProviderLogin', ['acp-antigravity']]]);
  assert.deepEqual(signInStep(), ['Step 1 of 2', 'Google sign-in for Gemini models']);
  // The official server opens no browser of its own: the window opens its page.
  await act(async () => pushLogin('fs1', { flowId: 'fs1', state: 'pending', url: consentPage }));
  assert.deepEqual(opened.slice(before), [consentPage]);

  // That step done, the same dialog moves on to the CLI's, whose login opened the browser itself: the dialog shows its
  // link, and the window opens no second tab.
  const dialogShown = signInDialog();
  await act(async () => pushLogin('fs1', { flowId: 'fs1', state: 'complete' }));
  await act(async () => undefined);
  assert.equal(signInDialog(), dialogShown);
  assert.deepEqual(core.begun().at(-1), ['beginOAuthProviderLogin', ['acp-antigravity-cli']]);
  assert.deepEqual(signInStep(), ['Step 2 of 2', 'Google sign-in for Claude models']);
  await act(async () => pushLogin('fs2', { flowId: 'fs2', state: 'pending', url: cliPage }));
  assert.deepEqual(opened.slice(before), [consentPage]);
  assert.equal(
    signInDialog().querySelector('.mixdog-settings__row-desc').textContent.split(' · ')[0],
    'antigravity.example'
  );
  for (const action of ['Open again', 'Copy link']) assert.ok(signInDialog().querySelector(`[aria-label="${action}"]`));

  // The last step done, the dialog closes by itself and cancels nothing.
  await act(async () => pushLogin('fs2', { flowId: 'fs2', state: 'complete' }));
  await act(async () => undefined);
  assert.equal(signInDialog(), null);
  assert.equal(core.begun().length, 2);
  assert.ok(core.calls.every(([capability]) => capability !== 'cancelOAuthProviderLogin'));
});

test('cancelling or a failed step ends the sign-in at that step, the steps before it staying signed in', async (t) => {
  const core = signInCore();
  await mount(t, acpAgents(true, official('signedOut', { canSignIn: true }), cli('signedOut', { canSignIn: true })), {
    run: core.run,
  });
  await act(async () => button(agentRow(), 'Connect').click());
  await act(async () => pushLogin('fs1', { flowId: 'fs1', state: 'complete' }));
  await act(async () => undefined);
  assert.deepEqual(signInStep(), ['Step 2 of 2', 'Google sign-in for Claude models']);
  await act(async () => button(signInDialog(), 'Cancel').click());
  // Only the open step's flow is cancelled; nothing signs the completed one out, and no step follows.
  assert.deepEqual(core.calls.slice(-1), [['cancelOAuthProviderLogin', ['fs2']]]);
  assert.equal(signInDialog(), null);
  assert.equal(core.begun().length, 2);
  assert.ok(core.calls.every(([capability]) => capability !== 'forgetProviderAuth'));

  // A step that fails stays on show, at its step, until closed; the next step does not start.
  await act(async () => button(agentRow(), 'Connect').click());
  await act(async () => pushLogin('fs3', { flowId: 'fs3', state: 'failed', error: 'consent was denied' }));
  await act(async () => undefined);
  assert.deepEqual(signInStep(), ['Step 1 of 2', 'Google sign-in for Gemini models']);
  assert.equal(waitLine(), 'Failed');
  assert.equal(signInDialog().querySelector('.error-notice-copy span')?.textContent, 'consent was denied');
  assert.equal(core.begun().length, 3);
  await act(async () => button(signInDialog(), 'Close').click());
  assert.equal(signInDialog(), null);
  assert.equal(core.begun().length, 3);
  // The connect ended at the Gemini step, which says why beside a Retry that starts that step again (#423).
  assert.deepEqual(words(agentRow()), ['Signed out', 'Gemini: Sign in to use Antigravity here.']);
  assert.equal(fault(agentRow()), 'Sign-in failed: consent was denied');
  await act(async () => button(agentRow(), 'Retry').click());
  assert.deepEqual(core.begun().at(-1), ['beginOAuthProviderLogin', ['acp-antigravity']]);
  assert.deepEqual(signInStep(), ['Step 1 of 2', 'Google sign-in for Gemini models']);
  assert.equal(fault(agentRow()), '');
});

test('a sign-in the core starts after its row is gone is cancelled and opens nothing', async (t) => {
  const begun = Promise.withResolvers();
  const calls = [];
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return capability === 'beginOAuthProviderLogin' ? begun.promise : {};
  };
  const render = await mount(t, acpAgents(true, official('signedOut', { canSignIn: true })), { run });
  const before = opened.length;
  await act(async () => button(agentRow(), 'Connect').click());
  await render(acpAgents(false, official('off')));
  await act(async () => begun.resolve({ flowId: 'late', url: consentPage, state: 'pending' }));
  assert.deepEqual(calls.slice(1), [['cancelOAuthProviderLogin', ['late']]]);
  assert.equal(signInDialog(), null);
  assert.equal(opened.length, before);
});

test('Sign in opens the page the core hands over, takes the code, and can be cancelled', async (t) => {
  const calls = [];
  let flow = 0;
  const run = async (capability, args) => {
    calls.push([capability, args]);
    if (capability === 'beginOAuthProviderLogin') {
      flow += 1;
      return {
        flowId: `f${flow}`,
        provider: 'acp-antigravity',
        url: null,
        state: 'pending',
        manualCodeSupported: true,
      };
    }
    if (capability === 'completeOAuthProviderLogin') return { flowId: args[0], state: 'pending' };
    return {};
  };
  const signedOut = acpAgents(true, agent('signedOut', { version: '1.5.15', canSignIn: true }));
  await mount(t, signedOut, { run });
  assert.deepEqual(words(agentRow()), ['Signed out', 'Sign in to use Antigravity here.']);
  await act(async () => button(agentRow(), 'Connect').click());
  assert.deepEqual(calls.at(-1), ['beginOAuthProviderLogin', ['acp-antigravity']]);
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Starting the agent and waiting for the sign-in page…']);
  // No look again (which updates the CLI) while the CLI's own sign-in runs; the dialog names no OAuth.
  assert.equal(agentRow().querySelector('button'), null);
  const signIn = document.querySelector('.mx-dialog-card');
  assert.doesNotMatch(
    [...signIn.querySelectorAll('[aria-label]')].map((node) => node.getAttribute('aria-label')).join(' '),
    /OAuth/
  );
  // The page arrives on the flow's feed; the window opens it once.
  const page = 'https://accounts.example/sign-in?code=1';
  const before = opened.length;
  await act(async () => pushLogin('f1', { flowId: 'f1', state: 'pending', url: page, manualCodeSupported: true }));
  assert.deepEqual(opened.slice(before), [page]);
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Finish signing in in your browser.']);

  const form = document.querySelector('.mx-dialog-card');
  form.querySelector('input[name="code"]').value = 'ABCD-1234';
  await act(async () => form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  assert.deepEqual(calls.at(-1), ['completeOAuthProviderLogin', ['f1', 'ABCD-1234']]);

  await act(async () => button(document.querySelector('.mx-dialog-card'), 'Cancel').click());
  assert.deepEqual(calls.at(-1), ['cancelOAuthProviderLogin', ['f1']]);
  assert.equal(document.querySelector('.mx-dialog-card'), null);
  // Closed before it finished, the sign-in says so beside a Retry.
  assert.deepEqual(words(agentRow()), ['Signed out', 'Sign in to use Antigravity here.']);
  assert.equal(fault(agentRow()), 'The sign-in was closed before it finished.');
  assert.equal(button(agentRow(), 'Retry').disabled, false);
});

test('Disconnect asks first, then has the core sign the agent out; the row follows the state it reports', async (t) => {
  const calls = [];
  const asked = [];
  const render = await mount(
    t,
    acpAgents(true, agent('ready', { version: '1.5.15', plan: 'Google AI Ultra', canSignIn: true, canSignOut: true })),
    {
      run: async (capability, args) => {
        calls.push([capability, args]);
        return true;
      },
      confirm: (options) => asked.push(options),
    }
  );
  await act(async () => button(agentRow(), 'Disconnect').click());
  assert.deepEqual(calls, []);
  assert.equal(asked.length, 1);
  // The settings window's own confirmation, as the user sees it.
  const shown = document.createElement('div');
  document.body.append(shown);
  const confirmation = createRoot(shown);
  t.after(async () => {
    await act(async () => confirmation.unmount());
    shown.remove();
  });
  await act(async () =>
    confirmation.render(
      React.createElement(SettingsConfirmDialog, {
        options: asked[0],
        onClose() {},
      })
    )
  );
  const dialogShown = document.querySelector('[role="alertdialog"]');
  assert.equal(dialogShown.querySelector('h2').textContent, 'Disconnect account?');
  // What else the sign-out does: the agent's running sessions end, and the CLI outside Mixdog shares the sign-in.
  assert.equal(
    dialogShown.querySelector('p').textContent,
    'Every Antigravity session running in Mixdog ends now. The agy command outside Mixdog uses the same sign-in, so it is signed out too.'
  );
  await act(async () => button(dialogShown, 'Disconnect').click());
  assert.deepEqual(calls, [['forgetProviderAuth', ['acp-antigravity']]]);

  await render(acpAgents(true, agent('signedOut', { version: '1.5.15', canSignIn: true })));
  assert.deepEqual(words(agentRow()), ['Signed out', 'Sign in to use Antigravity here.']);
  assert.ok(button(agentRow(), 'Connect'));

  // Connected with both presets ready: one Disconnect warns of the CLI outside Mixdog and signs both presets out.
  calls.length = 0;
  await render(
    acpAgents(
      true,
      official('ready', { version: '1.5.2', canSignOut: true }),
      cli('ready', { version: '1.5.16', canSignOut: true })
    )
  );
  await act(async () => button(agentRow(), 'Disconnect').click());
  assert.equal(
    asked[1].description,
    'Every Antigravity session running in Mixdog ends now. The agy command outside Mixdog uses the same sign-in, so it is signed out too.'
  );
  await act(async () => asked[1].onConfirm());
  assert.deepEqual(calls, [
    ['forgetProviderAuth', ['acp-antigravity']],
    ['forgetProviderAuth', ['acp-antigravity-cli']],
  ]);
  // With neither preset offering sign-out, the connected card has no Disconnect button.
  await render(acpAgents(true, official('ready', { version: '1.5.2' }), cli('ready')));
  assert.equal(button(agentRow(), 'Disconnect'), undefined);
});

test('a reading the core withdrew is no longer painted, and a sign-in from the card reads usage again', async (t) => {
  const { publishUsageDashboard } = await import('../usage-dashboard-store.ts');
  const reading = (usedPct) => ({
    id: 'acp-antigravity',
    label: 'Antigravity ACP',
    status: 'partial',
    updatedAt: Date.now(),
    windows: [{ label: 'Pro', usedPct }],
  });
  publishUsageDashboard({ rows: [reading(40)] });
  const run = async (capability) =>
    capability === 'beginOAuthProviderLogin'
      ? { flowId: 'f-usage', provider: 'acp-antigravity', url: null, state: 'pending' }
      : {};
  await mount(t, acpAgents(true, agent('ready', { version: '1.5.15', canSignIn: true })), { run });
  assert.deepEqual(card(agentRow()).usage, [['PRO', '40%']]);

  // Signed out, or another account signed in: the core's dashboard holds no reading of the agent any more.
  await act(async () => publishUsageDashboard({ rows: [{ id: 'openai-oauth', authenticated: true }] }));
  assert.deepEqual(card(agentRow()).usage, []);

  const reads = [];
  window.mixdogDesktop.readCapabilities = async (requests) => {
    reads.push(...requests);
    return requests.map(() => ({ ok: true, value: { rows: [reading(7)] } }));
  };
  t.after(() => delete window.mixdogDesktop.readCapabilities);
  await act(async () => agentRow().querySelector('button[aria-label="Sign in with another account"]').click());
  await act(async () => pushLogin('f-usage', { flowId: 'f-usage', state: 'complete' }));
  assert.deepEqual(reads, [
    {
      capability: 'getUsageDashboard',
      args: [{ refresh: true, refreshSetup: false, refreshProviders: ['acp-antigravity'] }],
    },
  ]);
  assert.deepEqual(card(agentRow()).usage, [['PRO', '7%']]);
});

test('an existing user with only the official server signed in installs the missing CLI and completes its sign-in', async (t) => {
  const core = signInCore();
  const installs = [];
  const answer = Promise.withResolvers();
  const render = await mount(
    t,
    acpAgents(true, official('ready', { version: '1.5.2' }), cli('notInstalled', { canInstall: true })),
    {
      run: core.run,
      invoke: (request) => {
        installs.push(request.args);
        return answer.promise;
      },
    }
  );
  assert.equal(agentRow().getAttribute('data-acp-state'), 'notInstalled');
  await act(async () => button(agentRow(), 'Install').click());
  assert.deepEqual(installs, [['acpAgents']]);
  await render(acpAgents(true, official('ready', { version: '1.5.2' }), cli('installing', { canInstall: true })));
  await act(async () => answer.resolve({ value: null }));
  await render(
    acpAgents(
      true,
      official('ready', { version: '1.5.2' }),
      cli('signedOut', { version: '1.5.16', canInstall: true, canSignIn: true })
    )
  );
  assert.deepEqual(core.begun(), [['beginOAuthProviderLogin', ['acp-antigravity-cli']]]);
  assert.deepEqual(signInStep(), [null, 'Google sign-in for Claude models']);
  await act(async () => pushLogin('fs1', { flowId: 'fs1', state: 'complete' }));
  await act(async () => undefined);
  assert.equal(signInDialog(), null);
});
