import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { JSDOM } from 'jsdom';
import { toolModulesSource } from '../test-support/test-dom.mjs';

const dom = new JSDOM('<!doctype html><html><body><main></main></body></html>', {
  url: 'https://mixdog.test/',
  pretendToBeVisual: true,
});
const domGlobals = { window: dom.window, document: dom.window.document };
for (const name of [
  'window',
  'document',
  'HTMLElement',
  'HTMLInputElement',
  'Node',
  'MutationObserver',
  'CustomEvent',
]) {
  globalThis[name] = domGlobals[name] ?? dom.window[name];
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.Element.prototype.scrollIntoView = () => {};
const { createRoot } = await import('react-dom/client');
const { OnboardingWizard } = await import('./OnboardingWizard.tsx');
const { readGithubStarred, rememberGithubStarred } = await import('./github-star-storage.ts');

test.after(() => dom.window.close());

const profile = {
  title: 'Before',
  experienceLevel: 'beginner',
  language: 'system',
  languages: [
    { id: 'system', label: 'System' },
    { id: 'ko', label: 'Korean' },
  ],
};

async function mount(t, { step = 0, reads = {}, starred = false, unmountOnDone = false, ...overrides } = {}) {
  window.localStorage.clear();
  window.localStorage.setItem('mixdog.onboarding.step', String(step));
  if (starred) rememberGithubStarred(true);
  const calls = [];
  const values = {
    getProviderSetup: { api: [], oauth: [] },
    getProfile: profile,
    ...reads,
  };
  const api = {
    readCapabilities: async (requests) => requests.map(({ capability }) => ({ ok: true, value: values[capability] })),
    invokeCapability: async (request) => {
      calls.push(request);
      return { value: {} };
    },
    ...overrides,
  };
  window.mixdogDesktop = api;
  let completed = 0;
  const root = createRoot(document.querySelector('main'));
  let mounted = true;
  const render = () =>
    root.render(
      mounted
        ? React.createElement(OnboardingWizard, {
            api,
            onDone: () => {
              completed += 1;
              if (unmountOnDone) {
                mounted = false;
                render();
              }
            },
          })
        : null
    );
  t.after(async () => {
    await act(async () => root.unmount());
  });
  await act(async () => render());
  return { api, calls, completed: () => completed };
}

function button(text) {
  const found = [...document.querySelectorAll('button')].find((entry) => entry.textContent.trim() === text);
  assert.ok(found, `Missing button: ${text}`);
  return found;
}

async function click(element) {
  assert.ok(element);
  await act(async () => element.click());
}

async function go(step) {
  await click(document.querySelectorAll('.onboarding-progress-bar')[step]);
}

async function choose(label, option) {
  await click(document.querySelector(`[role="combobox"][aria-label="${label}"]`));
  await click([...document.querySelectorAll('[role="option"]')].find((entry) => entry.textContent.trim() === option));
}

test('profile saving blocks conflicting controls and retains the saved language after failure', async (t) => {
  const save = Promise.withResolvers();
  const calls = [];
  await mount(t, {
    invokeCapability: async (request) => {
      calls.push(request);
      return save.promise;
    },
  });
  await choose('Response language', 'Korean');
  const language = document.querySelector('[aria-label="Response language"]');
  assert.equal(language.disabled, true);
  assert.equal(language.textContent.trim(), 'System');
  assert.equal(button('Next').disabled, true);
  await act(async () => save.reject(new Error('Profile save failed')));
  assert.equal(language.textContent.trim(), 'System');
  assert.equal(language.disabled, false);
  // An unclassified failure heads with the save that failed; its own text is behind Show details.
  const notice = document.querySelector('.error-notice');
  assert.match(notice.textContent, /Couldn't save your profile\./);
  await act(async () => notice.querySelector('[aria-expanded]').click());
  assert.match(notice.querySelector('.error-notice-details').textContent, /Profile save failed/);
  assert.equal(calls.length, 1);
});

test('the wizard is profile, appearance, providers, Git, and star, and plain Start finishes without starring', async (t) => {
  const opened = [];
  let starCalls = 0;
  const { calls, completed } = await mount(t, {
    githubStarStatus: async () => ({ available: true, starred: false }),
    starGithub: async () => {
      starCalls += 1;
      return { starred: true };
    },
    openExternal: async (url) => void opened.push(url),
  });
  assert.equal(document.querySelectorAll('.onboarding-progress-bar').length, 5);
  await go(4);
  assert.equal(document.querySelector('h1').textContent.trim(), 'You’re all set!');
  assert.equal(
    document.querySelector('.onboarding-complete-desc').textContent.trim(),
    'Your preferences are set. You can change them later in Settings.'
  );
  assert.ok(document.querySelector('.onboarding-complete-mark'));
  assert.equal(document.querySelector('.onboarding-card-actions'), null);
  await click(button('Start'));
  assert.deepEqual(calls.at(-1), { capability: 'skipOnboarding', args: [] });
  assert.equal(completed(), 1);
  assert.equal(window.localStorage.getItem('mixdog.onboarding.step'), null);
  assert.equal(starCalls, 0);
  assert.deepEqual(opened, []);
  assert.equal(readGithubStarred(), false);
});

async function settle() {
  await act(async () => {
    for (let index = 0; index < 5; index += 1) await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

async function mountSignedInGit(t, { config, fail = false, gitCliStatus }) {
  const writes = [];
  const account = { login: 'tester', name: 'Test User', email: 'test@example.com' };
  await mount(t, {
    step: 3,
    gitCliStatus,
    githubCliStatus: async () => ({ installed: true, authenticated: true, login: 'tester' }),
    githubCliAccount: async () => account,
    gitGlobalConfig: async () => config,
    setGitGlobalConfig: async (key, value) => {
      writes.push([key, value]);
      if (fail) throw new Error('Git config denied');
      return { name: account.name, email: account.email, defaultBranch: '' };
    },
  });
  await settle();
  return writes;
}

test('an existing commit identity is left alone', async (t) => {
  const writes = await mountSignedInGit(t, { config: { name: 'Me', email: 'me@example.com', defaultBranch: '' } });
  assert.deepEqual(writes, []);
  assert.match(document.body.textContent, /Commits and pull requests are ready to go/);
});

test('the Git step installs missing Git separately from a connected GitHub account', async (t) => {
  const installation = Promise.withResolvers();
  let installed = false;
  let attempts = 0;
  const { calls } = await mount(t, {
    step: 3,
    githubCliStatus: async () => ({ installed: true, authenticated: true, login: 'tester' }),
    gitCliStatus: async () => ({ installed }),
    gitGlobalConfig: async () => ({ name: 'Me', email: 'me@example.com' }),
    installGitCli: async () => {
      if (++attempts === 1) return { installed: false };
      await installation.promise;
      installed = true;
      return { installed };
    },
  });
  assert.equal(attempts, 0);
  assert.doesNotMatch(document.body.textContent, /Commits and pull requests are ready to go/);
  await click(button('Install Git CLI'));
  assert.ok(document.querySelector('.error-notice'));
  await go(2);
  assert.equal(document.querySelector('.error-notice'), null);
  await go(3);
  const install = button('Install Git CLI');
  await click(install);
  assert.equal(install.disabled, true);
  assert.equal(button('Next').disabled, true);
  await act(async () => installation.resolve());
  assert.equal(install.isConnected, false);
  assert.equal(document.querySelector('.error-notice'), null);
  assert.match(document.body.textContent, /Commits and pull requests are ready to go/);
  await click(button('Next'));
  assert.deepEqual(
    calls.filter((call) => call.capability === 'setBuiltinToolEnabled').map((call) => call.args),
    [['git', true]]
  );
});

test('a provisional setup is never shown as connected and is followed through same answers and failures to the authoritative one', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  // The no-secrets snapshot reads configured enablement as auth; the real read finds no credential.
  const provisional = {
    pendingSecrets: true,
    api: [{ id: 'gemini', name: 'Gemini API', authenticated: true }],
    oauth: [{ id: 'anthropic-oauth', name: 'Anthropic OAuth', authenticated: true }],
  };
  const real = {
    api: [{ id: 'gemini', name: 'Gemini API', authenticated: false }],
    oauth: [{ id: 'anthropic-oauth', name: 'Anthropic OAuth', authenticated: false }],
  };
  // The store hands back the very same pending object while credentials load, then a read fails both ways.
  const answers = [
    { ok: true, value: provisional },
    { ok: true, value: provisional },
    { ok: true, value: provisional },
    { ok: false, error: 'setup down' },
    'throw',
    { ok: true, value: real },
  ];
  let reads = 0;
  await mount(t, {
    step: 2,
    readCapabilities: async (requests) => {
      if (!requests.some(({ capability }) => capability === 'getProviderSetup')) return [];
      const answer = answers[reads++];
      if (answer === 'throw') throw new Error('bridge gone');
      return requests.map(({ capability }) =>
        capability === 'getProviderSetup' ? answer : { ok: true, value: profile }
      );
    },
  });
  const offersConnect = () =>
    [...document.querySelectorAll('button')].some((entry) =>
      /^(Connect|Replace|Forget)$/.test(entry.textContent.trim())
    );
  const advance = async () => {
    await act(async () => t.mock.timers.tick(2_000));
    await act(async () => new Promise((resolve) => setImmediate(resolve)));
  };
  for (let read = 1; read < answers.length - 1; read += 1) {
    assert.doesNotMatch(document.body.textContent, /Connected/);
    assert.ok(!offersConnect());
    assert.match(document.body.textContent, /Checking…/);
    await advance();
    assert.equal(reads, read + 1);
  }
  await advance();
  assert.equal(reads, answers.length);
  assert.doesNotMatch(document.body.textContent, /Connected|Checking…/);
  assert.ok(button('Connect'));
  await act(async () => t.mock.timers.tick(10_000));
  assert.equal(reads, answers.length, 'an authoritative setup is not read again');
});

test("a pick in the wizard replaces the Lead's model that the row shows", async (t) => {
  const model = (name) => ({ provider: 'openai-oauth', model: name, display: name, effortOptions: [] });
  let lead = { provider: 'openai-oauth', model: 'lead-before' };
  const writes = [];
  await mount(t, {
    step: 2,
    reads: {
      getProviderSetup: { api: [], oauth: [{ id: 'openai-oauth', name: 'OpenAI OAuth', authenticated: true }] },
    },
    listProviderModels: async () => [model('lead-before'), model('lead-after')],
    getSnapshot: async () => ({}),
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'listPresets') return { value: [{ id: 'workflow-lead', ...lead }] };
      if (capability !== 'setRoute') return { value: {} };
      writes.push(args[0]);
      lead = { provider: args[0].provider, model: args[0].model };
      return { value: { preset: { id: 'workflow-lead', ...lead } } };
    },
  });
  await settle();
  const shown = () => document.querySelector('.onboarding-rows button').textContent;
  assert.match(shown(), /lead-before/i);
  await click(document.querySelector('.onboarding-rows button'));
  await settle();
  await click(document.querySelector('.route-sheet button'));
  await settle();
  await click([...document.querySelectorAll('.model-option-row')].find((row) => /lead-after/i.test(row.textContent)));
  await settle();
  assert.match(shown(), /lead-after/i);
  assert.deepEqual(
    writes.map(({ provider, model: name }) => [provider, name]),
    [['openai-oauth', 'lead-after']]
  );
  assert.equal('onlyIfEmpty' in writes[0], false);
});

/** The wizard at its providers over a core whose two Antigravity presets, the official server (Gemini) and the CLI, stand
 *  as `publish` says; the sign-ins it began, and `settleLogin`, the end of the newest. */
async function mountAntigravity(t, overrides = {}) {
  const modules = toolModulesSource();
  const loginListeners = new Set();
  const signIns = [];
  const installs = [];
  const switches = [];
  const member = (id, provider, { state, ...extra }) => ({
    id,
    label: 'Antigravity',
    provider,
    command: 'agy',
    state,
    models: state === 'ready' ? [{ id: 'm', name: 'Model' }] : [],
    canInstall: true,
    canSignIn: true,
    ...extra,
  });
  const as = (value) => (typeof value === 'string' ? { state: value } : value);
  const publish = (gemini, cli) =>
    act(async () =>
      modules.publish({
        acpAgents: {
          enabled: gemini !== 'off',
          agents: [
            member('antigravity', 'acp-antigravity', as(gemini)),
            member('antigravity-cli', 'acp-antigravity-cli', as(cli)),
          ],
        },
      })
    );
  await publish('off', 'off');
  const oauth = ['antigravity-oauth', 'grok-oauth', 'anthropic-oauth', 'openai-oauth'];
  await mount(t, {
    step: 2,
    reads: { getProviderSetup: { api: [], oauth: oauth.map((id) => ({ id, name: id, authenticated: false })) } },
    getSnapshot: async () => ({}),
    sections: {
      ...modules.sections,
      subscribeLoginUpdated(listener) {
        loginListeners.add(listener);
        return () => loginListeners.delete(listener);
      },
      subscribeLoginFeedLost: () => () => undefined,
      loginFeed: async () => ({ state: null, lost: false }),
    },
    invokeCapability: async ({ capability, args }) => {
      if (/Builtin/.test(capability)) switches.push([capability, ...args]);
      if (capability === 'installBuiltinFeature') {
        const install = Promise.withResolvers();
        installs.push(install);
        return install.promise;
      }
      if (capability !== 'beginOAuthProviderLogin') return { value: {} };
      signIns.push(args[0]);
      return { value: { flowId: `f${signIns.length}`, state: 'pending', url: null } };
    },
    ...overrides,
  });
  await settle();
  const row = () => document.querySelector('[data-acp-agent]');
  return {
    publish,
    switches,
    signIns,
    installs,
    row,
    words: () => [...row().querySelectorAll('small')].map((node) => node.textContent),
    action: () => row().querySelector('.onboarding-provider-action button')?.textContent,
    async settleLogin(state, more) {
      const flowId = `f${signIns.length}`;
      await act(async () => {
        for (const listener of [...loginListeners]) listener({ flowId, state: { flowId, state, ...more } });
      });
      await settle();
    },
  };
}

test('one Connect of Antigravity switches it on, installs it and signs in to both of its parts', async (t) => {
  const row = (provider, model, display) => ({ provider, model, display, effortOptions: [], runner: 'acp' });
  const wizard = await mountAntigravity(t, {
    listProviderModels: async () => [
      row('acp-antigravity', 'gemini-4', 'Gemini 4'),
      row('acp-antigravity-cli', 'claude-opus-6', 'Claude Opus 6'),
    ],
  });
  assert.deepEqual(
    [...document.querySelectorAll('.onboarding-provider-list b')].map((node) => node.textContent),
    ['ChatGPT', 'Claude', 'Antigravity', 'Grok', 'Other subscriptions']
  );
  assert.deepEqual(wizard.words(), ['Not connected']);
  assert.equal(document.querySelector('.onboarding-rows'), null);
  assert.deepEqual(wizard.switches, [], 'nothing is switched on, looked for or downloaded before the press');

  await click(wizard.row().querySelector('button'));
  await wizard.publish('checking', 'checking');
  assert.deepEqual(wizard.words(), ['Connecting…']);
  await wizard.publish('notInstalled', 'waiting');
  await wizard.publish('installing', 'waiting');
  assert.deepEqual(wizard.words(), ['Installing…']);
  assert.ok(wizard.row().querySelector('[role="progressbar"]'));
  // The next steps stay open to the person meanwhile.
  assert.equal(button('Next').disabled, false);
  await wizard.publish('signedOut', 'waiting');
  await act(async () => wizard.installs[0].resolve({ value: {} }));
  await settle();
  assert.deepEqual(wizard.signIns, ['acp-antigravity']);
  assert.match(document.querySelector('.mx-dialog-card').textContent, /Google sign-in for Gemini models/);

  // The CLI waited on Gemini's sign-in: it is installed after it, and its own sign-in follows.
  await wizard.settleLogin('complete');
  await wizard.publish('ready', 'checking');
  await wizard.publish('ready', 'notInstalled');
  assert.equal(wizard.installs.length, 2);
  await wizard.publish('ready', 'signedOut');
  await act(async () => wizard.installs[1].resolve({ value: {} }));
  await settle();
  assert.deepEqual(wizard.signIns, ['acp-antigravity', 'acp-antigravity-cli']);
  assert.match(document.querySelector('.mx-dialog-card').textContent, /Google sign-in for Claude models/);
  await wizard.settleLogin('complete');
  // The sign-in's end may come before the agent's report of it: nothing is begun again.
  assert.equal(wizard.signIns.length, 2);
  await wizard.publish('ready', 'ready');
  await settle();
  assert.deepEqual(wizard.words(), ['Connected']);
  assert.equal(wizard.action(), undefined);
  assert.equal(document.querySelector('.mx-dialog-card'), null);
  assert.deepEqual(wizard.switches, [
    ['setBuiltinToolEnabled', 'acpAgents', true],
    ['installBuiltinFeature', 'acpAgents'],
    ['installBuiltinFeature', 'acpAgents'],
  ]);

  // Its models are offered under the list, where no model is picked yet, in one press.
  await click(document.querySelector('.onboarding-rows button'));
  await settle();
  assert.deepEqual([...document.querySelectorAll('.model-option-row')].map((node) => node.textContent).sort(), [
    'Claude Opus 6',
    'Gemini 4',
  ]);
});

test('Antigravity stands at the state it was left in, with the one action that goes on from there', async (t) => {
  const wizard = await mountAntigravity(t);
  const refused = { state: 'failed', message: 'This account is not eligible.', canSignOut: true };
  const failed = { state: 'notInstalled', lastError: { action: 'install', message: '503' } };
  const note = 'Gemini models do not run on this computer. Antigravity offers its Claude and GPT models here.';
  for (const [gemini, cli, words, action] of [
    ['signedOut', 'signedOut', ['Not connected'], 'Connect'],
    [failed, 'waiting', ['Not connected', 'Install failed: 503'], 'Retry'],
    ['versionTooOld', 'waiting', ['Update needed'], 'Update'],
    [refused, 'ready', ['Gemini: Failed', 'This account is not eligible.'], 'Disconnect'],
    ['ready', 'signedOut', ['Claude and GPT: Not connected'], 'Connect'],
    ['unsupported', 'signedOut', ['Not connected', note], 'Connect'],
    ['unsupported', { state: 'ready', models: [] }, ['No models', 'No models are available.', note], 'Check again'],
    ['unsupported', 'unsupported', ['Not supported'], undefined],
    ['installing', 'waiting', ['Installing…'], undefined],
  ]) {
    await wizard.publish(gemini, cli);
    assert.deepEqual([wizard.words(), wizard.action()], [words, action]);
  }
  assert.deepEqual(wizard.switches, []);

  // Both parts signed out, one dialog walks them; closed at the second, the first stays and nothing else begins.
  await wizard.publish('signedOut', 'signedOut');
  await click(wizard.row().querySelector('button'));
  await settle();
  assert.match(document.querySelector('.mx-dialog-card').textContent, /Step 1 of 2/);
  await wizard.settleLogin('complete');
  await click(button('Cancel'));
  await wizard.publish('ready', 'signedOut');
  await settle();
  assert.deepEqual(wizard.signIns, ['acp-antigravity', 'acp-antigravity-cli']);
  assert.deepEqual(wizard.words(), ['Claude and GPT: Not connected', 'The sign-in was closed before it finished.']);
  assert.equal(wizard.action(), 'Retry');
  assert.equal(wizard.installs.length, 0);

  // An install that ends under another provider's sign-in leaves that one alone: its own opens after it.
  await wizard.publish('notInstalled', 'waiting');
  await click(wizard.row().querySelector('button'));
  await wizard.publish('installing', 'waiting');
  await click(button('Connect'));
  await settle();
  await wizard.publish('signedOut', 'waiting');
  await act(async () => wizard.installs[0].resolve({ value: {} }));
  await settle();
  assert.deepEqual(wizard.signIns.slice(2), ['openai-oauth']);
  await click(button('Cancel'));
  await settle();
  assert.deepEqual(wizard.signIns.slice(2), ['openai-oauth', 'acp-antigravity']);
});

test('a Connect of Antigravity that ends short of connected is over: no later report opens a sign-in', async (t) => {
  const wizard = await mountAntigravity(t);
  const refused = { state: 'failed', message: 'This account is not eligible.', canSignOut: true };
  const connectInto = async (gemini, cli = 'waiting') => {
    await wizard.publish('off', 'off');
    await click(wizard.row().querySelector('button'));
    await wizard.publish('checking', 'checking');
    await wizard.publish(gemini, cli);
  };
  for (const [gemini, cli] of [
    [refused],
    [{ state: 'ready', models: [] }],
    ['unsupported', 'unsupported'],
    [{ state: 'notInstalled', canInstall: false }],
    [{ state: 'signedOut', canSignIn: false }],
  ]) {
    await connectInto(gemini, cli);
    await wizard.publish('signedOut', 'waiting');
    await settle();
    assert.deepEqual(wizard.signIns, [], JSON.stringify(gemini));
  }

  await connectInto(refused);
  await click(button('Disconnect'));
  const confirm = [...document.querySelectorAll('.mx-dialog-card button')];
  await click(confirm.find((entry) => entry.textContent === 'Disconnect'));
  await wizard.publish('signedOut', 'waiting');
  await settle();
  assert.deepEqual(wizard.signIns, []);
  assert.equal(document.querySelector('.mx-dialog-card'), null);
  assert.equal(wizard.action(), 'Connect');
});

test('an Antigravity sign-in closed while it settles shows what follows only once no other dialog is open', async (t) => {
  const wizard = await mountAntigravity(t);
  const dialogs = () => [...document.querySelectorAll('.mx-dialog-card')].map((node) => node.textContent);
  const closeIntoQuestion = async () => {
    await wizard.settleLogin('pending', { settling: true });
    await click(button('Close'));
    assert.deepEqual(dialogs(), []);
    await click(document.querySelector('[aria-label="Skip setup"]'));
  };
  const onlyQuestion = () => {
    assert.equal(dialogs().length, 1);
    assert.match(dialogs()[0], /Skip Mixdog setup\?/);
  };
  await wizard.publish('signedOut', 'signedOut');
  await click(wizard.row().querySelector('button'));
  await settle();

  await closeIntoQuestion();
  await wizard.settleLogin('complete');
  onlyQuestion();
  assert.deepEqual(wizard.signIns, ['acp-antigravity']);
  await click(button('Cancel'));
  await settle();
  assert.deepEqual(wizard.signIns, ['acp-antigravity', 'acp-antigravity-cli']);
  assert.equal(dialogs().length, 1);
  assert.match(dialogs()[0], /Step 2 of 2/);

  await closeIntoQuestion();
  await wizard.settleLogin('failed', { error: 'consent was denied' });
  onlyQuestion();
  await click(button('Cancel'));
  await settle();
  assert.equal(dialogs().length, 1);
  assert.match(dialogs()[0], /consent was denied/);
});

for (const unavailable of [false, true]) {
  test(`SSH onboarding shows desktop availability without credential actions (offline=${unavailable})`, async (t) => {
    const { calls } = await mount(t, {
      step: 2,
      reads: {
        getProviderSetup: {
          managedByClient: true,
          unavailable,
          oauth: [{ id: 'anthropic-oauth', name: 'Anthropic OAuth', usable: true }],
          api: [
            { id: 'gemini', name: 'Gemini API', usable: false },
            { id: 'custom-lab', name: 'Lab Gateway', usable: true },
          ],
          local: [{ id: 'mixdog-local', name: 'Local Provider', usable: true }],
        },
      },
    });
    assert.match(document.body.textContent, /Uses providers from your desktop; manage accounts locally\./);
    assert.equal(document.querySelector('input[type="password"]'), null);
    const actions = [...document.querySelectorAll('button')].map((button) => button.textContent.trim());
    assert.ok(!actions.some((text) => /^(Connect|Forget|Replace|Save|Get API key)/.test(text)));
    assert.deepEqual(calls, []);
    if (unavailable) {
      assert.match(document.body.textContent, /Connect the desktop to view its providers/);
      assert.doesNotMatch(document.body.textContent, /Lab Gateway/);
    } else {
      for (const name of ['Anthropic OAuth', 'Gemini API', 'Lab Gateway', 'Local Provider']) {
        assert.ok(document.body.textContent.includes(name), name);
      }
      assert.match(document.body.textContent, /Not connected/);
    }
  });
}

for (const [label, openBehavior, expectedOpens] of [
  ['when openExternal succeeded', () => Promise.resolve(), 1],
  ['while openExternal is pending', () => new Promise(() => {}), 1],
  [
    'after openExternal rejected',
    (attempt) => (attempt === 1 ? Promise.reject(new Error('blocked')) : Promise.resolve()),
    2,
  ],
]) {
  test(`completion failure keeps resume and retry yields ${expectedOpens} launch (${label})`, async (t) => {
    let skipAttempts = 0;
    const opened = [];
    const { completed } = await mount(t, {
      step: 4,
      githubStarStatus: async () => ({ available: false, starred: false }),
      openExternal: (url) => {
        opened.push(url);
        return openBehavior(opened.length);
      },
      invokeCapability: async ({ capability }) => {
        if (capability === 'skipOnboarding' && ++skipAttempts === 1) throw new Error('daemon busy');
        return { value: {} };
      },
    });
    await click(button('Star + Start'));
    assert.equal(completed(), 0);
    assert.equal(window.localStorage.getItem('mixdog.onboarding.step'), '4');
    assert.ok(document.querySelector('.error-notice'));
    await click(button('Star + Start'));
    assert.equal(completed(), 1);
    assert.equal(window.localStorage.getItem('mixdog.onboarding.step'), null);
    assert.equal(opened.length, expectedOpens);
  });
}
