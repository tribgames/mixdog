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
const words = (row) => [
  row.querySelector('.extensions-item-status').textContent,
  row.querySelector('small').textContent,
];
/** A signed-in agent's row: the provider account card, with its one account's name, marks, usage rows and actions. */
const card = (row) => ({
  title: row.querySelector('.provider-accounts-heading b')?.textContent ?? null,
  account: row.querySelector('.provider-account-name b')?.textContent ?? null,
  renamed: Boolean(row.querySelector('button.provider-account-name')),
  marks: [...row.querySelectorAll('.provider-account-title .settings-status')].map((node) => node.textContent),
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
const checkAgain = () => dialog().querySelector('button[aria-label="Check again"]');

test('Antigravity ACP is among the providers, off with its switch until the user turns it on', async (t) => {
  const calls = [];
  const render = await mount(t, acpAgents(false, agent('off')), {
    run: async (capability, args) => {
      calls.push([capability, args]);
      return {};
    },
  });
  const toggle = () => dialog().querySelector('input[type="checkbox"]');
  assert.equal(dialog().querySelector('h3').textContent, 'Antigravity ACP');
  assert.equal(toggle().checked, false);
  assert.equal(toggle().getAttribute('aria-label'), 'Antigravity ACP');
  assert.equal(agentRow(), null, 'nothing of the agents is shown or looked at while it is off');
  await act(async () => toggle().click());
  assert.deepEqual(calls, [['setBuiltinToolEnabled', ['acpAgents', true]]]);

  await render(acpAgents(true, agent('checking')));
  assert.equal(toggle().checked, true);
  assert.deepEqual(words(agentRow()), ['Checking…', 'Looking for agy…']);

  // Signed in, the agent is the provider account card.
  await render(acpAgents(true, agent('ready', { version: '1.5.15', models: [{ id: 'g', name: 'Gemini' }] })));
  assert.deepEqual(card(agentRow()), signedIn);
  await act(async () => toggle().click());
  assert.deepEqual(calls.at(-1), ['setBuiltinToolEnabled', ['acpAgents', false]]);

  // A host with no ACP agents reports none: no section.
  await render(undefined);
  assert.equal(dialog(), null);
});

test('every agent state the core can report reads truthfully and leaves a next step', async (t) => {
  const reported = [
    ['checking', {}, ['Checking…', 'Looking for agy…'], 'muted'],
    ['installing', { canInstall: true }, ['Installing…', 'Downloading and installing Antigravity.'], 'muted'],
    [
      'updating',
      { canInstall: true, version: '1.5.1' },
      ['Updating…', 'Updating Antigravity to the newest version.'],
      'muted',
    ],
    [
      'notInstalled',
      {},
      ['Not found', 'The agy command was not found. Install Antigravity, then check again.'],
      'warn',
    ],
    [
      'versionUnknown',
      {},
      ['Version unknown', 'agy did not report its version. Update Antigravity, then check again.'],
      'warn',
    ],
    [
      'versionTooOld',
      { version: '1.3.3' },
      ['Update needed', 'Antigravity 1.3.3 is installed; 1.5.1 or later is needed.'],
      'warn',
    ],
    ['signedOut', { version: '1.5.15' }, ['Signed out', 'Run agy in a terminal to sign in, then check again.'], 'warn'],
    ['failed', { message: 'ACP mode exited (code 2)' }, ['Failed', 'ACP mode exited (code 2)'], 'danger'],
    [
      'waiting',
      { message: "Finish Antigravity's step 1 first: Antigravity is signed out. Sign in to it in Settings." },
      ['Waiting…', "Finish Antigravity's step 1 first: Antigravity is signed out. Sign in to it in Settings."],
      'muted',
    ],
    // What the wire can carry beyond the documented values.
    ['off', {}, ['Not checked', 'Not checked yet. Check again to look for it.'], 'muted'],
    [
      'paused',
      {},
      [
        'Not understood',
        'This version of Mixdog does not understand the state "paused". Check again, or update Mixdog.',
      ],
      'warn',
    ],
    [
      'notInstalled',
      { id: 'no-command', command: '' },
      ['Not found', 'Antigravity was not found. Install it, then check again.'],
      'warn',
    ],
    [
      'versionTooOld',
      { id: 'no-versions', minimumVersion: '' },
      ['Update needed', 'A newer version of Antigravity is needed.'],
      'warn',
    ],
    [
      'signedOut',
      { id: 'no-login', command: '' },
      ['Signed out', 'Sign in to Antigravity in a terminal, then check again.'],
      'warn',
    ],
  ];
  const render = await mount(
    t,
    // Agents of no shared service: each is its own row.
    acpAgents(
      true,
      ...reported.map(([state, extra], index) => agent(state, { ...extra, id: `a${index}`, provider: `acp-a${index}` }))
    )
  );
  reported.forEach(([state, extra, expected, tone], index) => {
    const row = agentRow(`a${index}`);
    assert.deepEqual(words(row), expected, `${state} ${extra.id ?? ''}`);
    assert.equal(row.getAttribute('data-tone'), tone, state);
    // Short of a check under way, the row itself holds the next step (held while the other agents' check runs).
    if (tone !== 'muted') assert.ok(row.querySelector('button'), `${state} ${extra.id ?? ''}`);
  });
  // Nothing is connected: the section's refresh waits for an account, as on a provider's card.
  assert.equal(checkAgain(), null);
  // A failed update beside an agent that still works: it stays Ready and says what failed.
  await render(
    acpAgents(
      true,
      agent('ready', { version: '1.5.15', lastError: { action: 'update', message: 'npm exited with 1' } })
    )
  );
  assert.deepEqual(card(agentRow()), signedIn);
  assert.equal(fault(agentRow()), 'Update failed: npm exited with 1');
  // A state not understood is never a check in progress: its row's Check again stays available.
  await render(acpAgents(true, agent('paused')));
  assert.equal(button(agentRow(), 'Check again').disabled, false);
  // On, with no agent reported: the section says so, and Check again is the way on.
  await render(acpAgents(true));
  assert.match(dialog().textContent, /No agents were reported/);
  assert.equal(checkAgain().disabled, false);
});

test('Check again asks the core to look again while the agents stay on', async (t) => {
  const calls = [];
  const render = await mount(t, acpAgents(true, agent('signedOut', { version: '1.5.15' })), {
    run: async (capability, args) => {
      calls.push([capability, args]);
      return { acpAgents: acpAgents(true, agent('checking', { version: '1.5.15' })) };
    },
  });
  // Signed out with no sign-in of its own, the row looks again.
  await act(async () => button(agentRow(), 'Check again').click());
  await render(acpAgents(true, agent('checking', { version: '1.5.15' })));
  assert.deepEqual(calls, [['setBuiltinToolEnabled', ['acpAgents', true]]]);
  assert.deepEqual(words(agentRow()), ['Checking…', 'Looking for agy…']);
  assert.equal(agentRow().querySelector('button'), null);

  // Connected, the account card carries the single refresh button (no duplicate header button) and rechecks the agent.
  await render(acpAgents(true, agent('ready', { version: '1.5.15' })));
  assert.deepEqual(card(agentRow()), signedIn);
  assert.equal(checkAgain(), null);
  const refresh = agentRow().querySelector('button[aria-label="Refresh usage"]');
  assert.ok(refresh);
  await act(async () => refresh.click());
  assert.deepEqual(calls, [
    ['setBuiltinToolEnabled', ['acpAgents', true]],
    ['setBuiltinToolEnabled', ['acpAgents', true]],
  ]);
});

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
const agentRows = () => dialog().querySelectorAll('[data-acp-agent]');
/** One preset of a group: its account card, or its own row beside a sibling's card. */
const memberRow = (id) => dialog().querySelector(`[data-acp-member="${id}"]`);

test('a step the core holds at one version says so and why in each state, names a newer install it kept, and offers no update', async (t) => {
  const why = 'the public registry now distributes a different program for this agent, so Mixdog installs the last compatible server.';
  const note = `Gemini models are held at version 1.5.2: ${why}`;
  const kept =
    'Gemini models are held at version 1.5.2; the newer version 1.5.3 installed here is kept. The public registry now distributes a different program for this agent, so Mixdog installs the last compatible server.';
  const says = (text) => dialog().textContent.includes(text);
  const updates = () => [...dialog().querySelectorAll('button')].filter((node) => node.textContent === 'Update');
  const render = await mount(
    t,
    acpAgents(true, official('ready', { version: '1.5.2', heldAt: '1.5.2' }), cli('ready', { version: '1.5.16' }))
  );
  assert.ok(says(note), dialog().textContent);
  assert.deepEqual(updates(), []);
  // Installed and not yet signed in, not installed, and after a failed install, the hold and its reason still show.
  for (const shown of [
    official('signedOut', { version: '1.5.2', heldAt: '1.5.2', canInstall: true, canSignIn: true }),
    official('notInstalled', { heldAt: '1.5.2', canInstall: true }),
    official('notInstalled', { heldAt: '1.5.2', canInstall: true, lastError: { action: 'install', message: 'refused' } }),
  ]) {
    await render(acpAgents(true, shown, cli('ready', { version: '1.5.16' })));
    assert.ok(says(note), `${shown.state}: ${dialog().textContent}`);
    assert.ok(!says(kept));
  }
  // A newer install the updater kept is named beside the version held, never as the held one.
  await render(acpAgents(true, official('ready', { version: '1.5.3', heldAt: '1.5.2' }), cli('ready', { version: '1.5.16' })));
  assert.ok(says(kept), dialog().textContent);
  assert.ok(!says('held at version 1.5.3'));
  assert.deepEqual(updates(), []);
  // A core that holds no version, as where the server is not supported, says nothing of one.
  await render(acpAgents(true, official('ready', { version: '1.5.2' }), cli('ready', { version: '1.5.16' })));
  assert.ok(!says('held at version'));
  await render(acpAgents(true, official('unsupported', { canInstall: true }), cli('ready', { version: '1.5.16' })));
  assert.ok(!says('held at version'));
  assert.ok(says('Gemini models do not run on this computer.'));
});

test('Antigravity counts as connected only when both presets are ready; the step not done stays on one row, named', async (t) => {
  const installs = [];
  const render = await mount(
    t,
    acpAgents(true, official('ready', { version: '1.5.2' }), cli('notInstalled', { canInstall: true })),
    {
      invoke: (request) => {
        installs.push(request.args);
        return { value: null };
      },
    }
  );
  assert.equal(agentRows().length, 1);
  // Only one preset is ready while the CLI is not installed: shown as needing install, not connected.
  assert.equal(agentRow().getAttribute('data-acp-state'), 'notInstalled');
  assert.deepEqual(words(agentRow()), [
    'Not installed',
    'Claude and GPT: Antigravity is not installed.',
  ]);
  await act(async () => button(agentRow(), 'Install').click());
  assert.deepEqual(installs, [['acpAgents']]);

  // Official server signed in, CLI signed out: shown as needing sign-in, not connected.
  await render(
    acpAgents(true, official('ready', { version: '1.5.2' }), cli('signedOut', { version: '1.5.16', canSignIn: true }))
  );
  assert.equal(agentRow().getAttribute('data-acp-state'), 'signedOut');
  assert.deepEqual(words(agentRow()), [
    'Signed out',
    'Claude and GPT: Sign in to use Antigravity here.',
  ]);
  assert.ok(button(agentRow(), 'Connect'));

  // CLI signed in, official server missing: also shown as needing install, not connected.
  await render(
    acpAgents(
      true,
      official('notInstalled', { canInstall: true }),
      cli('ready', { version: '1.5.16', canSignOut: true })
    )
  );
  assert.equal(agentRow().getAttribute('data-acp-state'), 'notInstalled');
  assert.deepEqual(words(agentRow()), ['Not installed', 'Gemini: Antigravity is not installed.']);
  assert.ok(button(agentRow(), 'Install'));

  // Connected only once both are ready: one account card.
  await render(acpAgents(true, official('ready', { version: '1.5.2' }), cli('ready', { version: '1.5.16' })));
  assert.equal(agentRows().length, 1);
  assert.equal(agentRow().getAttribute('data-acp-state'), 'ready');
  assert.deepEqual(card(agentRow()), signedIn);
  assert.equal(dialog().querySelectorAll('.provider-accounts-list').length, 1);
});

test('an account with Gemini models only is connected: the CLI step that has no models for it is done', async (t) => {
  await mount(
    t,
    acpAgents(true, official('ready', { version: '1.5.2' }), cli('ready', { version: '1.5.16', models: [] }))
  );
  assert.equal(agentRow().getAttribute('data-acp-state'), 'ready');
  assert.deepEqual(card(agentRow()), signedIn);
});

test('an Antigravity whose CLI is ready and whose Gemini step is not done names that step and what failed, unconnected', async (t) => {
  const ready = cli('ready', { version: '1.5.19', canSignOut: true });
  const render = await mount(t, acpAgents(true, official('ready', { version: '1.5.2', models: [] }), ready));
  // Signed in, the official server reported no model: no Gemini, and no connection.
  assert.equal(agentRow().getAttribute('data-acp-state'), 'noModels');
  assert.deepEqual(words(agentRow()), [
    'No models',
    'Gemini: No models are available.',
  ]);
  assert.equal(card(agentRow()).title, null);
  assert.ok(button(agentRow(), 'Check again'));

  // Its build could not be had: the failure, and a Retry of the install. A refused download is never "not found".
  const refused = 'https://storage.googleapis.com/x.tar.gz is not on a host the build may come from';
  await render(
    acpAgents(true, official('notInstalled', { canInstall: true, lastError: { action: 'install', message: refused } }), ready)
  );
  assert.deepEqual(words(agentRow()), ['Not installed', 'Gemini: Antigravity is not installed.']);
  assert.equal(fault(agentRow()), `Install failed: ${refused}`);
  assert.ok(button(agentRow(), 'Retry'));

  // Its server did not start: in its words, with a Retry that has the core look again (the CLI's sign-in is no account
  // to leave for it).
  await render(acpAgents(true, official('failed', { message: 'it did not open a session within 30 s' }), ready));
  assert.deepEqual(words(agentRow()), ['Failed', 'Gemini: it did not open a session within 30 s']);
  assert.ok(button(agentRow(), 'Retry'));
});

test('a CLI whose ACP mode never answered says why beside a Retry that has the core look again', async (t) => {
  const calls = [];
  const why = 'the agent could not be started: it did not open a session within 30 s';
  const failed = cli('failed', { version: '1.5.16', message: why });
  await mount(t, acpAgents(true, official('ready', { version: '1.5.2' }), failed), {
    run: async (capability, args) => {
      calls.push([capability, args]);
      return {};
    },
  });
  assert.deepEqual(words(agentRow()), ['Failed', `Claude and GPT: ${why}`]);
  await act(async () => button(agentRow(), 'Retry').click());
  assert.deepEqual(calls, [['setBuiltinToolEnabled', ['acpAgents', true]]]);
});

test('the connected Antigravity card shows the CLI usage report', async (t) => {
  const { publishUsageDashboard } = await import('../usage-dashboard-store.ts');
  const reading = (id, label, usedPct) => ({
    id,
    label: 'Antigravity ACP',
    status: 'partial',
    updatedAt: Date.now(),
    windows: [{ label, usedPct }],
  });
  publishUsageDashboard({
    rows: [reading('acp-antigravity-cli', 'Flash', 10)],
  });
  t.after(() =>
    publishUsageDashboard({
      rows: [{ ...reading('acp-antigravity-cli', '', 0), windows: [] }],
    })
  );
  await mount(t, acpAgents(true, official('ready', { version: '1.5.2' }), cli('ready', { version: '1.5.16' })));
  assert.deepEqual(card(agentRow()).usage, [['FLASH', '10%']]);
});

test('a usage window names the models it meters beside the label it is kept under (#423)', async (t) => {
  const { publishUsageDashboard } = await import('../usage-dashboard-store.ts');
  const row = (windows) => ({
    id: 'acp-antigravity-cli',
    label: 'Antigravity ACP',
    status: 'partial',
    updatedAt: Date.now(),
    windows,
  });
  publishUsageDashboard({
    rows: [
      row([
        { label: '5H', group: 'Gemini', usedPct: 24 },
        { label: '7D', group: 'Gemini', usedPct: 30 },
        { label: '5H Claude/GPT', usedPct: 0 },
      ]),
    ],
  });
  t.after(() => publishUsageDashboard({ rows: [row([])] }));
  await mount(t, acpAgents(true, official('ready', { version: '1.5.2' }), cli('ready', { version: '1.5.16' })));
  assert.deepEqual(card(agentRow()).usage, [
    ['5H GEMINI', '24%'],
    ['7D GEMINI', '30%'],
    ['5H CLAUDE/GPT', '0%'],
  ]);
});

test('an official server that does not run on this computer leaves Antigravity usable and says what it offers instead', async (t) => {
  const note = () => dialog().querySelector('.extensions-note')?.textContent ?? '';
  const instead = 'Gemini models do not run on this computer. Antigravity offers its Claude and GPT models here.';
  const render = await mount(
    t,
    acpAgents(true, official('unsupported', { canInstall: true }), cli('ready', { version: '1.5.16' }))
  );
  assert.equal(agentRows().length, 1);
  assert.deepEqual(card(agentRow()), signedIn);
  assert.equal(note(), instead);

  // The CLI's step is the only one: it is no numbered step.
  await render(
    acpAgents(true, official('unsupported', { canInstall: true }), cli('notInstalled', { canInstall: true }))
  );
  assert.deepEqual(words(agentRow()), ['Not installed', 'Antigravity is not installed.']);
  assert.ok(button(agentRow(), 'Install'));
  assert.equal(note(), instead);

  // With nothing else to run, the agent itself does not run here, and nothing installs.
  await render(acpAgents(true, official('unsupported', { canInstall: true })));
  assert.deepEqual(words(agentRow()), ['Not supported', 'Antigravity does not run on this computer.']);
  assert.equal(agentRow().querySelector('button'), null);
  assert.equal(note(), '');
});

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
const signInDialog = () => document.querySelector('.settings-oauth-dialog');
/** The dialog's step as the user reads it: its counter (none for a single step) and what it signs in to. */
const signInStep = () => {
  const step = signInDialog().querySelector('[data-oauth-step]');
  return step && [step.querySelector('small')?.textContent ?? null, step.querySelector('b').textContent];
};
const waitLine = () => signInDialog().querySelector('.settings-oauth-wait').textContent;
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
  assert.equal(signInDialog().querySelector('.settings-oauth-host').textContent, 'antigravity.example');
  for (const action of ['Open again', 'Copy link']) assert.ok(signInDialog().querySelector(`[aria-label="${action}"]`));

  // The last step done, the dialog closes by itself and cancels nothing.
  await act(async () => pushLogin('fs2', { flowId: 'fs2', state: 'complete' }));
  await act(async () => undefined);
  assert.equal(signInDialog(), null);
  assert.equal(core.begun().length, 2);
  assert.ok(core.calls.every(([capability]) => capability !== 'cancelOAuthProviderLogin'));
});

test('connecting Antigravity runs the Gemini step first, its install then its sign-in, and the CLI step after it', async (t) => {
  const core = signInCore();
  const render = await mount(
    t,
    acpAgents(true, official('notInstalled', { canInstall: true }), cli('signedOut', { canSignIn: true })),
    { run: core.run }
  );
  // The CLI could sign in, but the Gemini step comes first: its install is the one way on.
  assert.deepEqual(words(agentRow()), ['Not installed', 'Gemini: Antigravity is not installed.']);
  assert.ok(button(agentRow(), 'Install'));
  assert.equal(button(agentRow(), 'Connect'), undefined);

  // Installed and signed out, the official server's sign-in comes before the CLI's install.
  await render(
    acpAgents(true, official('signedOut', { canSignIn: true }), cli('notInstalled', { canInstall: true }))
  );
  assert.deepEqual(words(agentRow()), ['Signed out', 'Gemini: Sign in to use Antigravity here.']);
  assert.equal(button(agentRow(), 'Install'), undefined);
  await act(async () => button(agentRow(), 'Connect').click());
  assert.deepEqual(core.begun(), [['beginOAuthProviderLogin', ['acp-antigravity']]]);
  assert.deepEqual(signInStep(), [null, 'Google sign-in for Gemini models']);

  // Closed before it finished, the connect ends at the Gemini step, saying so beside a Retry; the CLI is not begun.
  await act(async () => button(signInDialog(), 'Cancel').click());
  assert.equal(fault(agentRow()), 'The sign-in was closed before it finished.');
  assert.ok(button(agentRow(), 'Retry'));
  assert.equal(core.begun().length, 1);
});

test('an install that ends well opens the sign-in it leaves to do; one that leaves the agent ready opens none', async (t) => {
  const core = signInCore();
  let answer = Promise.withResolvers();
  const render = await mount(t, acpAgents(true, official('notInstalled', { canInstall: true })), {
    run: core.run,
    invoke: () => answer.promise,
  });
  await act(async () => button(agentRow(), 'Install').click());
  await render(acpAgents(true, official('installing', { canInstall: true })));
  await act(async () => answer.resolve({ value: null }));
  // The core is still looking at what it installed: nothing opens yet.
  await render(acpAgents(true, official('checking', { canInstall: true })));
  assert.equal(signInDialog(), null);
  await render(acpAgents(true, official('signedOut', { canInstall: true, canSignIn: true })));
  assert.deepEqual(core.begun(), [['beginOAuthProviderLogin', ['acp-antigravity']]]);
  assert.ok(signInDialog());
  await act(async () => button(signInDialog(), 'Cancel').click());
  // The sign-in opens once per install: the row signed out again opens nothing by itself.
  await render(acpAgents(true, official('signedOut', { version: '1.5.2', canInstall: true, canSignIn: true })));
  assert.equal(core.begun().length, 1);

  answer = Promise.withResolvers();
  await render(acpAgents(true, official('versionTooOld', { canInstall: true, version: '1.5.1' })));
  await act(async () => button(agentRow(), 'Update').click());
  await act(async () => answer.resolve({ value: null }));
  await render(acpAgents(true, official('ready', { version: '1.5.2', canInstall: true, canSignIn: true })));
  assert.equal(signInDialog(), null);
  assert.equal(core.begun().length, 1);

  // Switched off before the core settled on what it installed, the agents leave no sign-in for the next time on.
  answer = Promise.withResolvers();
  await render(acpAgents(true, official('notInstalled', { canInstall: true })));
  await act(async () => button(agentRow(), 'Install').click());
  await render(acpAgents(true, official('installing', { canInstall: true })));
  await act(async () => answer.resolve({ value: null }));
  await render(acpAgents(true, official('checking', { canInstall: true })));
  await render(acpAgents(false, official('off')));
  await render(acpAgents(true, official('signedOut', { canInstall: true, canSignIn: true })));
  assert.equal(signInDialog(), null);
  assert.equal(core.begun().length, 1);
});

test('a preset already signed in is skipped: the missing sign-in is one step with no counter', async (t) => {
  const core = signInCore();
  const render = await mount(
    t,
    acpAgents(true, official('ready', { version: '1.5.2' }), cli('signedOut', { canSignIn: true })),
    {
      run: core.run,
    }
  );
  await act(async () => button(agentRow(), 'Connect').click());
  assert.deepEqual(core.begun(), [['beginOAuthProviderLogin', ['acp-antigravity-cli']]]);
  assert.deepEqual(signInStep(), [null, 'Google sign-in for Claude models']);
  await act(async () => button(signInDialog(), 'Cancel').click());

  // The official server's step alone; a window on another machine opens its page, the core's browser being the host's.
  await render(acpAgents(true, official('signedOut', { canSignIn: true }), cli('ready', { version: '1.5.16' })));
  window.mixdogRemoteServer = 'wss://host.example';
  t.after(() => delete window.mixdogRemoteServer);
  const before = opened.length;
  await act(async () => button(agentRow(), 'Connect').click());
  assert.deepEqual(core.begun().at(-1), ['beginOAuthProviderLogin', ['acp-antigravity']]);
  assert.deepEqual(signInStep(), [null, 'Google sign-in for Gemini models']);
  await act(async () => pushLogin('fs2', { flowId: 'fs2', state: 'pending', url: consentPage }));
  assert.deepEqual(opened.slice(before), [consentPage]);
  await act(async () => button(signInDialog(), 'Cancel').click());
});

test('the row offers only what the presets in its own state can do', async (t) => {
  const core = signInCore();
  const render = await mount(
    t,
    acpAgents(true, official('signedOut', { version: '1.5.2' }), cli('ready', { version: '1.5.16', canSignIn: true })),
    { run: core.run }
  );
  // The signed-out preset cannot sign in here: no Sign in that would sign the other one in again.
  assert.deepEqual(words(agentRow()), [
    'Signed out',
    'Gemini: Run agy in a terminal to sign in, then check again.',
  ]);
  assert.equal(button(agentRow(), 'Connect'), undefined);
  assert.deepEqual(core.begun(), []);

  // A preset that does not run here lends its sibling no Install and no failure.
  await render(
    acpAgents(
      true,
      official('unsupported', { canInstall: true, lastError: { action: 'install', message: 'Download failed: 503' } }),
      cli('notInstalled')
    )
  );
  assert.equal(button(agentRow(), 'Install'), undefined);
  assert.equal(fault(agentRow()), '');

  // Nor does a usable preset in another state: its failure stays with its own row state.
  await render(
    acpAgents(
      true,
      official('updating', { canInstall: true, version: '1.5.1' }),
      cli('notInstalled', { canInstall: true, lastError: { action: 'install', message: 'Download failed: 503' } })
    )
  );
  assert.deepEqual(words(agentRow()), [
    'Updating…',
    'Gemini: Updating Antigravity to the newest version.',
  ]);
  assert.equal(fault(agentRow()), '');
  await render(
    acpAgents(
      true,
      official('versionTooOld', { canInstall: true, version: '1.5.1' }),
      cli('ready', { version: '1.5.16', lastError: { action: 'update', message: '429' } })
    )
  );
  assert.equal(fault(agentRow()), '');
  assert.ok(button(agentRow(), 'Update'));
  assert.equal(button(agentRow(), 'Retry'), undefined);
});

test('a ready group card error is not duplicated in the bottom notice when an update fails', async (t) => {
  const answer = Promise.withResolvers();
  const render = await mount(
    t,
    acpAgents(
      true,
      official('versionTooOld', { canInstall: true, version: '1.5.1' }),
      cli('ready', { version: '1.5.16' })
    ),
    { invoke: () => answer.promise }
  );
  await act(async () => button(agentRow(), 'Update').click());
  await render(
    acpAgents(
      true,
      official('ready', { version: '1.5.2' }),
      cli('ready', { version: '1.5.16', lastError: { action: 'update', message: '429' } })
    )
  );
  await act(async () => answer.reject(new Error('Antigravity could not be updated: 429')));
  assert.equal(fault(agentRow()), 'Update failed: 429');
  assert.equal(dialog().textContent.split('429').length - 1, 1);
});

test('Back on a phone closes a sign-in of steps, the step under way included', async (t) => {
  document.documentElement.setAttribute('data-mixdog-mobile-tabs', '1');
  t.after(() => document.documentElement.removeAttribute('data-mixdog-mobile-tabs'));
  const core = signInCore();
  await mount(t, acpAgents(true, official('signedOut', { canSignIn: true }), cli('signedOut', { canSignIn: true })), {
    run: core.run,
  });
  await act(async () => button(agentRow(), 'Connect').click());
  await act(async () => pushLogin('fs1', { flowId: 'fs1', state: 'complete' }));
  await act(async () => undefined);
  assert.deepEqual(signInStep(), ['Step 2 of 2', 'Google sign-in for Claude models']);
  // Back leaves the sign-in's history entry; a popstate that stays on it is not a Back.
  await act(async () => {
    const popped = new Promise((resolve) =>
      window.addEventListener('popstate', () => setTimeout(resolve, 0), { once: true })
    );
    history.back();
    await popped;
  });
  assert.equal(signInDialog(), null);
  assert.deepEqual(core.calls.slice(-1), [['cancelOAuthProviderLogin', ['fs2']]]);
  assert.equal(core.begun().length, 2);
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

test('a sign-in dialog distinguishes waiting for the sign-in page from finishing in the browser', async (t) => {
  const core = signInCore();
  await mount(t, acpAgents(true, official('signedOut', { canSignIn: true }), cli('signedOut', { canSignIn: true })), {
    run: core.run,
  });
  await act(async () => button(agentRow(), 'Connect').click());
  // Before the agent emits a sign-in URL, both dialog and row say we are starting the agent and waiting for its page.
  assert.equal(waitLine(), 'Starting the agent and waiting for the sign-in page…');
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Starting the agent and waiting for the sign-in page…']);
  assert.equal(signInDialog().querySelector('.settings-oauth-host'), null);

  // Once the URL arrives, both switch to finishing sign-in in the browser alongside the host controls.
  await act(async () => pushLogin('fs1', { flowId: 'fs1', state: 'pending', url: consentPage }));
  assert.equal(waitLine(), 'Finish signing in in your browser.');
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Finish signing in in your browser.']);
  assert.equal(signInDialog().querySelector('.settings-oauth-host')?.textContent, 'accounts.google.com');
  await act(async () => button(signInDialog(), 'Cancel').click());
});

test('a sign-in whose agent process died keeps one short summary and puts stderr behind Show details', async (t) => {
  const core = signInCore();
  let beginError = null;
  const run = async (capability, args) => {
    if (capability === 'beginOAuthProviderLogin' && beginError) {
      const error = beginError;
      beginError = null;
      throw error;
    }
    return core.run(capability, args);
  };
  await mount(t, acpAgents(true, official('signedOut', { canSignIn: true })), { run });
  await act(async () => button(agentRow(), 'Connect').click());
  const closedError = [
    'the agent process ended: Open the following link to authenticate the ACP server: https://accounts.google.com/o/oauth2/v2/auth?client_id=c&state=st',
    'Traceback (most recent call last):',
    '  File "agy_acp_server.py", line 42',
    'RuntimeError: unexpected stderr output',
  ].join('\n');
  await act(async () => pushLogin('fs1', { flowId: 'fs1', state: 'failed', error: closedError }));
  assert.equal(waitLine(), 'Failed');
  assert.equal(signInDialog().querySelector('.error-notice-copy span')?.textContent, 'the agent process ended');
  const detailsButton = button(signInDialog(), 'Show details');
  assert.ok(detailsButton, 'stderr output goes behind Show details');
  assert.equal(signInDialog().querySelector('.error-notice-details'), null);
  await act(async () => detailsButton.click());
  assert.match(signInDialog().textContent, /RuntimeError: unexpected stderr output/);
  await act(async () => button(signInDialog(), 'Close').click());
  // Closing the dialog keeps only the same short summary on the row, never the agent's stderr.
  assert.equal(fault(agentRow()), 'Sign-in failed: the agent process ended');
  assert.doesNotMatch(agentRow().textContent, /Traceback|RuntimeError|agy_acp_server|accounts\.google\.com/);

  // A start-time process failure thrown before a flow exists uses the same short summary on dialog and row.
  beginError = new Error(closedError);
  await act(async () => button(agentRow(), 'Retry').click());
  assert.equal(signInDialog().querySelector('.error-notice-copy span')?.textContent, 'the agent process ended');
  assert.equal(signInDialog().querySelector('.error-notice-details'), null);
  const startDetails = button(signInDialog(), 'Show details');
  assert.ok(startDetails, 'start failure stderr stays behind Show details');
  await act(async () => startDetails.click());
  assert.match(signInDialog().textContent, /RuntimeError: unexpected stderr output/);
  await act(async () => button(signInDialog(), 'Close').click());
  assert.equal(fault(agentRow()), 'Sign-in failed: the agent process ended');
  assert.doesNotMatch(agentRow().textContent, /Traceback|RuntimeError|agy_acp_server|accounts\.google\.com/);

  // Short single-line reason stays directly in the summary without a redundant Show details toggle.
  await act(async () => button(agentRow(), 'Retry').click());
  await act(async () => pushLogin('fs2', { flowId: 'fs2', state: 'failed', error: 'consent was denied' }));
  assert.equal(signInDialog().querySelector('.error-notice-copy span')?.textContent, 'consent was denied');
  assert.equal(button(signInDialog(), 'Show details'), undefined);
  await act(async () => button(signInDialog(), 'Close').click());
  assert.equal(fault(agentRow()), 'Sign-in failed: consent was denied');
});

test('after pasting the redirect address, the wait line does not keep asking to finish in the browser', async (t) => {
  let completeAnswer = Promise.withResolvers();
  const run = async (capability, args) => {
    if (capability === 'beginOAuthProviderLogin') {
      return { flowId: 'fp1', provider: args[0], url: consentPage, state: 'pending', manualCodeSupported: true };
    }
    if (capability === 'completeOAuthProviderLogin') return completeAnswer.promise;
    return {};
  };
  await mount(t, acpAgents(true, official('signedOut', { canSignIn: true })), { run });
  await act(async () => button(agentRow(), 'Connect').click());
  assert.equal(waitLine(), 'Finish signing in in your browser.');
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Finish signing in in your browser.']);

  // Submitting a pasted address switches both the dialog and row back to the pre-change generic wait while pending.
  const form = signInDialog().querySelector('.settings-oauth-code');
  form.querySelector('input[name="code"]').value = 'http://127.0.0.1:4321/callback?code=ok';
  await act(async () => form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  assert.equal(waitLine(), 'Waiting…');
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Waiting…']);

  // Still pending after completeOAuthProviderLogin resolves: both stay on Waiting… until settling.
  await act(async () => completeAnswer.resolve({ flowId: 'fp1', state: 'pending', manualCodeSupported: true }));
  assert.equal(waitLine(), 'Waiting…');
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Waiting…']);

  // Once settling starts, both switch to the settling label.
  await act(async () => pushLogin('fp1', { flowId: 'fp1', state: 'pending', url: consentPage, settling: true }));
  assert.equal(waitLine(), 'Signed in. Reading the models…');
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Signed in. Reading the models…']);

  // If a pasted address is rejected, the error is shown and the browser prompt returns on both dialog and row.
  await act(async () => button(signInDialog(), 'Close').click());
  completeAnswer = Promise.withResolvers();
  await act(async () => pushLogin('fp1', { flowId: 'fp1', state: 'cancelled' }));
  await act(async () => button(agentRow(), 'Connect').click());
  assert.equal(waitLine(), 'Finish signing in in your browser.');
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Finish signing in in your browser.']);
  const retryForm = signInDialog().querySelector('.settings-oauth-code');
  retryForm.querySelector('input[name="code"]').value = 'not-a-redirect';
  await act(async () => retryForm.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  assert.equal(waitLine(), 'Waiting…');
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Waiting…']);
  await act(async () => completeAnswer.reject(new Error('pasted sign-in url is invalid')));
  assert.equal(waitLine(), 'Finish signing in in your browser.');
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Finish signing in in your browser.']);
  await act(async () => button(signInDialog(), 'Cancel').click());
});

test('a sign-in done while the core reads its models says so, and closing it then goes on to the next step', async (t) => {
  const core = signInCore();
  const steps = acpAgents(true, official('signedOut', { canSignIn: true }), cli('signedOut', { canSignIn: true }));
  await mount(t, steps, { run: core.run });
  await act(async () => button(agentRow(), 'Connect').click());
  await act(async () => pushLogin('fs1', { flowId: 'fs1', state: 'pending', url: consentPage }));
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Finish signing in in your browser.']);
  assert.ok(button(signInDialog(), 'Cancel'));

  // Signed in: no page is left to open, and the wait is the core reading what the account runs.
  await act(async () => pushLogin('fs1', { flowId: 'fs1', state: 'pending', url: consentPage, settling: true }));
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Signed in. Reading the models…']);
  assert.equal(waitLine(), 'Signed in. Reading the models…');
  assert.equal(signInDialog().querySelector('.settings-oauth-host'), null);
  assert.equal(button(signInDialog(), 'Cancel'), undefined);
  await act(async () => button(signInDialog(), 'Close').click());
  assert.equal(signInDialog(), null);
  // The step is signed in, not closed before it finished: nothing is cancelled, and the row says the reading goes on.
  assert.ok(core.calls.every(([capability]) => capability !== 'cancelOAuthProviderLogin'));
  assert.equal(fault(agentRow()), '');
  assert.deepEqual(words(agentRow()), ['Signing in…', 'Signed in. Reading the models…']);
  // The reading ends: the walk goes on to the CLI's step, in the dialog again.
  await act(async () => pushLogin('fs1', { flowId: 'fs1', state: 'complete' }));
  await act(async () => undefined);
  assert.deepEqual(core.begun().at(-1), ['beginOAuthProviderLogin', ['acp-antigravity-cli']]);
  assert.deepEqual(signInStep(), ['Step 2 of 2', 'Google sign-in for Claude models']);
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
  const signIn = document.querySelector('.settings-oauth-dialog');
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

  const form = document.querySelector('.settings-oauth-code');
  form.querySelector('input[name="code"]').value = 'ABCD-1234';
  await act(async () => form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  assert.deepEqual(calls.at(-1), ['completeOAuthProviderLogin', ['f1', 'ABCD-1234']]);

  await act(async () => button(document.querySelector('.settings-oauth-dialog'), 'Cancel').click());
  assert.deepEqual(calls.at(-1), ['cancelOAuthProviderLogin', ['f1']]);
  assert.equal(document.querySelector('.settings-oauth-dialog'), null);
  // Closed before it finished, the sign-in says so beside a Retry.
  assert.deepEqual(words(agentRow()), ['Signed out', 'Sign in to use Antigravity here.']);
  assert.equal(fault(agentRow()), 'The sign-in was closed before it finished.');
  assert.equal(button(agentRow(), 'Retry').disabled, false);
});

test('a signed-in agent is the provider account card: one account in use under its plan, its usage, and no rename', async (t) => {
  const { publishUsageDashboard } = await import('../usage-dashboard-store.ts');
  const resetAt = Date.now() + 3_600_000;
  publishUsageDashboard({
    rows: [
      {
        id: 'acp-antigravity',
        label: 'Antigravity ACP',
        status: 'connected',
        updatedAt: Date.now(),
        windows: [
          { label: 'Pro', usedPct: 40, resetAt },
          { label: 'Flash', usedPct: 5, resetAt },
        ],
      },
    ],
  });
  const render = await mount(
    t,
    acpAgents(true, agent('ready', { version: '1.5.15', plan: 'Google AI Ultra', canSignIn: true, canSignOut: true }))
  );
  // The agent names no one: the plan it reports stands where a provider's row says who the account is.
  assert.deepEqual(card(agentRow()), {
    title: 'Antigravity ACP',
    account: 'Google AI Ultra',
    renamed: false,
    marks: ['In use'],
    usage: [
      ['PRO', '40%'],
      ['FLASH', '5%'],
    ],
    actions: ['Disconnect'],
  });
  assert.equal(agentRow().querySelectorAll('.provider-accounts-list > li').length, 1);

  // An agent that reports no plan and offers no sign-out: the account is still listed, with nothing to disconnect.
  await render(acpAgents(true, agent('ready', { version: '1.5.15' })));
  assert.deepEqual(card(agentRow()).actions, []);
  assert.equal(card(agentRow()).account, 'Account 1');
  assert.equal(agentRow().querySelector('button[aria-label="Sign in with another account"]'), null);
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
  const dialogShown = shown.querySelector('[role="alertdialog"]');
  assert.equal(dialogShown.querySelector('h3').textContent, 'Disconnect account?');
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

test('an account the agent refused can still be disconnected, to sign in with another', async (t) => {
  const calls = [];
  const asked = [];
  await mount(
    t,
    acpAgents(
      true,
      official('failed', { version: '1.5.2', canSignOut: true, message: 'This account is not eligible.' })
    ),
    {
      run: async (capability, args) => {
        calls.push([capability, args]);
        return true;
      },
      confirm: (options) => asked.push(options),
    }
  );
  assert.deepEqual(words(agentRow()), ['Failed', 'This account is not eligible.']);
  await act(async () => button(agentRow(), 'Disconnect').click());
  assert.equal(asked.length, 1);
  await act(async () => asked[0].onConfirm());
  assert.deepEqual(calls, [['forgetProviderAuth', ['acp-antigravity']]]);
});

test("the official server's sign-in asks a browser elsewhere for the address its page ended on", async (t) => {
  const run = async (capability, args) =>
    capability === 'beginOAuthProviderLogin'
      ? { flowId: 'fr1', provider: args[0], url: consentPage, state: 'pending', manualCodeSupported: true }
      : {};
  await mount(t, acpAgents(true, official('signedOut', { canSignIn: true })), { run });
  await act(async () => button(agentRow(), 'Connect').click());
  await act(async () =>
    pushLogin('fr1', { flowId: 'fr1', state: 'pending', url: consentPage, manualCodeSupported: true })
  );
  const form = signInDialog().querySelector('.settings-oauth-code');
  assert.equal(form.querySelector('b').textContent, 'Sign-in redirect URL or code');
  assert.equal(
    form.querySelector('input[name="code"]').getAttribute('placeholder'),
    'Paste the final redirect URL or code'
  );
  await act(async () => button(signInDialog(), 'Cancel').click());
});

test('the + of a signed-in agent runs its sign-in again, which replaces the one account it keeps', async (t) => {
  const calls = [];
  const run = async (capability, args) => {
    calls.push([capability, args]);
    return capability === 'beginOAuthProviderLogin'
      ? { flowId: 'f1', provider: 'acp-antigravity', url: null, state: 'pending', manualCodeSupported: true }
      : {};
  };
  await mount(t, acpAgents(true, agent('ready', { version: '1.5.15', canSignIn: true })), { run });
  const add = () => agentRow().querySelector('button[aria-label="Sign in with another account"]');
  assert.match(add().getAttribute('title'), /replaces this one/);
  await act(async () => add().click());
  assert.deepEqual(calls.at(-1), ['beginOAuthProviderLogin', ['acp-antigravity']]);
  assert.equal(agentRow().getAttribute('data-acp-state'), 'signingIn');
  assert.equal(add().disabled, true);
  assert.ok(document.querySelector('.settings-oauth-dialog'));
});

test("the agent's card shows its reading also when a provider's row lists the same quota", async (t) => {
  const { publishUsageDashboard } = await import('../usage-dashboard-store.ts');
  publishUsageDashboard({
    rows: [
      { id: 'antigravity-oauth', group: 'oauth', authenticated: true, windows: [{ label: '7D', usedPct: 20 }] },
      {
        id: 'acp-antigravity',
        label: 'Antigravity ACP',
        status: 'partial',
        sameQuotaAs: 'antigravity-oauth',
        updatedAt: Date.now(),
        windows: [{ label: '7D', usedPct: 20 }],
      },
    ],
  });
  await mount(t, acpAgents(true, agent('ready', { version: '1.5.15' })));
  assert.deepEqual(card(agentRow()).usage, [['7D', '20%']]);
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

test('switching accounts on a connected Antigravity card walks both sign-in steps in sequence', async (t) => {
  const core = signInCore();
  await mount(
    t,
    acpAgents(
      true,
      official('ready', { version: '1.5.2', canSignIn: true }),
      cli('ready', { version: '1.5.16', canSignIn: true })
    ),
    { run: core.run }
  );
  await act(async () => agentRow().querySelector('button[aria-label="Sign in with another account"]').click());
  assert.deepEqual(core.begun(), [['beginOAuthProviderLogin', ['acp-antigravity']]]);
  assert.deepEqual(signInStep(), ['Step 1 of 2', 'Google sign-in for Gemini models']);
  await act(async () => pushLogin('fs1', { flowId: 'fs1', state: 'complete' }));
  await act(async () => undefined);
  assert.deepEqual(core.begun(), [
    ['beginOAuthProviderLogin', ['acp-antigravity']],
    ['beginOAuthProviderLogin', ['acp-antigravity-cli']],
  ]);
  assert.deepEqual(signInStep(), ['Step 2 of 2', 'Google sign-in for Claude models']);
  await act(async () => pushLogin('fs2', { flowId: 'fs2', state: 'complete' }));
  await act(async () => undefined);
  assert.equal(signInDialog(), null);
});

test('a half-signed-in Antigravity row offers Disconnect beside Connect or Install and signs out only signed-in members', async (t) => {
  const calls = [];
  const asked = [];
  const render = await mount(
    t,
    acpAgents(
      true,
      official('ready', { version: '1.5.2', canSignOut: true }),
      cli('signedOut', { version: '1.5.16', canSignIn: true })
    ),
    {
      run: async (capability, args) => {
        calls.push([capability, args]);
        return true;
      },
      confirm: (options) => asked.push(options),
    }
  );
  assert.ok(button(agentRow(), 'Connect'));
  assert.ok(button(agentRow(), 'Disconnect'));
  await act(async () => button(agentRow(), 'Disconnect').click());
  assert.equal(asked[0].description, 'Every Antigravity session running in Mixdog ends now.');
  await act(async () => asked[0].onConfirm());
  assert.deepEqual(calls, [['forgetProviderAuth', ['acp-antigravity']]]);

  // Official server signed in, CLI not installed: offers both Install and Disconnect.
  calls.length = 0;
  await render(
    acpAgents(
      true,
      official('ready', { version: '1.5.2', canSignOut: true }),
      cli('notInstalled', { canInstall: true })
    )
  );
  assert.ok(button(agentRow(), 'Install'));
  assert.ok(button(agentRow(), 'Disconnect'));
  await act(async () => button(agentRow(), 'Disconnect').click());
  assert.equal(asked[1].description, 'Every Antigravity session running in Mixdog ends now.');
  await act(async () => asked[1].onConfirm());
  assert.deepEqual(calls, [['forgetProviderAuth', ['acp-antigravity']]]);

  // CLI signed in, official server not installed: Disconnect warns about external agy and signs out only the CLI.
  calls.length = 0;
  await render(
    acpAgents(
      true,
      official('notInstalled', { canInstall: true }),
      cli('ready', { version: '1.5.16', canSignOut: true })
    )
  );
  assert.ok(button(agentRow(), 'Install'));
  assert.ok(button(agentRow(), 'Disconnect'));
  await act(async () => button(agentRow(), 'Disconnect').click());
  assert.equal(
    asked[2].description,
    'Every Antigravity session running in Mixdog ends now. The agy command outside Mixdog uses the same sign-in, so it is signed out too.'
  );
  await act(async () => asked[2].onConfirm());
  assert.deepEqual(calls, [['forgetProviderAuth', ['acp-antigravity-cli']]]);
});
