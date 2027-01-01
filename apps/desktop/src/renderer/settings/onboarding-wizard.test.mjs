import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { JSDOM } from 'jsdom';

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
