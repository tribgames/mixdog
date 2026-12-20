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

async function typeTitle(value) {
  const input = document.querySelector('input[name="title"]');
  await act(async () => {
    input.focus();
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input, value);
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  return input;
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

test('Ctrl+Enter commits the focused profile title before leaving the step', async (t) => {
  const save = Promise.withResolvers();
  const calls = [];
  await mount(t, {
    invokeCapability: async (request) => {
      calls.push(request);
      return save.promise;
    },
  });
  const input = await typeTitle('After');
  await act(async () =>
    input.dispatchEvent(
      new window.KeyboardEvent('keydown', {
        key: 'Enter',
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      })
    )
  );
  assert.deepEqual(calls[0], { capability: 'setProfile', args: [{ title: 'After' }] });
  assert.match(document.querySelector('h1').textContent, /Make it yours/);
  await act(async () => save.resolve({ value: {} }));
  await click(button('Next'));
  await go(0);
  assert.equal(document.querySelector('input[name="title"]').value, 'After');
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

test('the Theme step follows the profile step and applies the picked tile at once', async (t) => {
  await mount(t, { step: 1 });
  assert.match(document.querySelector('h1').textContent, /Pick how the app looks/);
  assert.equal(
    document.querySelector('.onboarding-progress-bar[title="Theme"]'),
    document.querySelectorAll('.onboarding-progress-bar')[1]
  );
  assert.equal(document.querySelector('[role="radio"][aria-checked="true"]').dataset.skin, 'dark');
  await click(document.querySelector('[role="radio"][data-skin="white"]'));
  assert.equal(window.localStorage.getItem('mixdog.desktop-theme-preference'), 'white');
  assert.equal(document.querySelector('[role="radio"][aria-checked="true"]').dataset.skin, 'white');
  assert.equal(document.querySelector('input[aria-label="UI font"]'), null, 'no fonts in onboarding');
});

test('Star + Start finishes while starring is pending and remembers only a confirmed star', async (t) => {
  const starring = Promise.withResolvers();
  const opened = [];
  let starCalls = 0;
  const { completed } = await mount(t, {
    step: 4,
    unmountOnDone: true,
    githubStarStatus: async () => ({ available: true, starred: false }),
    starGithub: () => {
      starCalls += 1;
      return starring.promise;
    },
    openExternal: async (url) => void opened.push(url),
  });
  await click(button('Star + Start'));
  assert.equal(starCalls, 1);
  assert.equal(completed(), 1);
  assert.equal(document.querySelector('.onboarding-dialog'), null);
  assert.equal(readGithubStarred(), false);
  assert.deepEqual(opened, []);
  await act(async () => starring.resolve({ starred: true }));
  await settle();
  assert.equal(readGithubStarred(), true);
  assert.deepEqual(opened, []);
});

test('providers explain the supported local-model installation path', async (t) => {
  await mount(t, { step: 2 });
  assert.match(document.body.textContent, /Local models/);
  assert.match(document.body.textContent, /local-provider skill checks your PC/);
  assert.doesNotMatch(document.body.textContent, /local endpoint/);
});

test('a finished GitHub sign-in shows the account at once instead of offering Sign in again', async (t) => {
  // The flow's progress is pushed on the core's login feed, not polled.
  const loginFeed = new Set();
  let statusCalls = 0;
  const account = { login: 'tester', name: 'Test User', email: 'test@example.com' };
  await mount(t, {
    step: 3,
    // First probe: signed out. The post-login refresh probe never settles, so
    // only the flow's own success can flip the card.
    githubCliStatus: () =>
      ++statusCalls === 1 ? Promise.resolve({ installed: true, authenticated: false }) : new Promise(() => {}),
    githubCliLoginStart: async () => ({ flowId: 'f1', state: 'code', code: 'ABCD-1234' }),
    sections: {
      subscribeLoginUpdated: (listener) => {
        loginFeed.add(listener);
        return () => void loginFeed.delete(listener);
      },
    },
    githubCliAccount: async () => account,
    gitGlobalConfig: async () => ({ name: account.name, email: account.email, defaultBranch: '' }),
    setGitGlobalConfig: async () => ({ name: account.name, email: account.email, defaultBranch: '' }),
  });
  await click(button('Sign in with GitHub'));
  assert.match(document.body.textContent, /ABCD-1234/);
  await act(async () => {
    for (const listener of [...loginFeed]) {
      listener({ flowId: 'f1', state: { flowId: 'f1', state: 'success', login: 'tester' } });
    }
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  assert.ok(
    ![...document.querySelectorAll('button')].some((entry) => entry.textContent.trim() === 'Sign in with GitHub')
  );
  assert.doesNotMatch(document.body.textContent, /ABCD-1234/);
  assert.match(document.querySelector('.onboarding-card-title').textContent, /tester/);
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

test('the commit identity follows the connected account without an identity step', async (t) => {
  const writes = await mountSignedInGit(t, { config: { name: '', email: '', defaultBranch: '' } });
  assert.deepEqual(writes, [
    ['user.name', 'Test User'],
    ['user.email', 'test@example.com'],
  ]);
  assert.match(document.body.textContent, /Commits and pull requests are ready to go/);
  assert.ok(![...document.querySelectorAll('button')].some((entry) => /commit identity/i.test(entry.textContent)));
});

test('the connected Git step points to the Extensions entry where Git is managed', async (t) => {
  const { BUILT_IN_FEATURES } = await import('./built-in-feature-registry.ts');
  const git = BUILT_IN_FEATURES.find((feature) => feature.id === 'git');
  await mountSignedInGit(t, { config: { name: 'Me', email: 'me@example.com', defaultBranch: '' } });
  const pointer = document.querySelector('.onboarding-card-actions small').textContent;
  assert.ok(pointer.includes(`Extensions → ${git.title}`), pointer);
});

test('an existing commit identity is left alone', async (t) => {
  const writes = await mountSignedInGit(t, { config: { name: 'Me', email: 'me@example.com', defaultBranch: '' } });
  assert.deepEqual(writes, []);
  assert.match(document.body.textContent, /Commits and pull requests are ready to go/);
});

test('a failed automatic identity is visible and never reports ready', async (t) => {
  await mountSignedInGit(t, { config: { name: '', email: '', defaultBranch: '' }, fail: true });
  const notice = document.querySelector('.error-notice');
  await act(async () => notice.querySelector('[aria-expanded]').click());
  assert.match(notice.querySelector('.error-notice-details').textContent, /Git config denied/);
  assert.doesNotMatch(document.body.textContent, /Commits and pull requests are ready to go/);
});

test('checking Git again after a failed probe resumes commit identity setup', async (t) => {
  let available = false;
  const writes = await mountSignedInGit(t, {
    config: { name: '', email: '', defaultBranch: '' },
    gitCliStatus: async () => {
      if (!available) throw new Error('Git probe failed');
      return { installed: true };
    },
  });
  assert.deepEqual(writes, []);
  assert.doesNotMatch(document.body.textContent, /Commits and pull requests are ready to go/);
  available = true;
  await click(button('Check again'));
  assert.deepEqual(writes, [
    ['user.name', 'Test User'],
    ['user.email', 'test@example.com'],
  ]);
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

for (const [name, github, git, installs] of [
  ['GitHub connected and system Git present', { installed: true, authenticated: true }, { installed: true }, true],
  ['GitHub signed out', { installed: true, authenticated: false }, { installed: true }, false],
  ['no system Git', { installed: true, authenticated: true }, { installed: false }, false],
]) {
  test(`moving past the Git step with ${name} ${installs ? 'installs' : 'leaves'} the Git built-in`, async (t) => {
    const account = { login: 'tester', name: 'Test User', email: 'test@example.com' };
    const { calls } = await mount(t, {
      step: 3,
      githubCliStatus: async () => github,
      gitCliStatus: async () => git,
      githubCliAccount: async () => account,
      gitGlobalConfig: async () => ({ name: account.name, email: account.email, defaultBranch: '' }),
    });
    await settle();
    await click(button('Next'));
    await settle();
    assert.deepEqual(
      calls.filter((call) => call.capability === 'setBuiltinToolEnabled').map((call) => call.args),
      installs ? [['git', true]] : []
    );
  });
}

for (const [label, step, starred, expectedProbes] of [
  ['confirmed while earlier steps are open', 0, false, 1],
  ['already remembered in storage', 4, true, 0],
]) {
  test(`a star ${label} shows only a primary Start action without re-starring`, async (t) => {
    let probes = 0;
    let starCalls = 0;
    const opened = [];
    const { completed } = await mount(t, {
      step,
      starred,
      githubStarStatus: async () => {
        probes += 1;
        return { available: true, starred: true };
      },
      starGithub: async () => {
        starCalls += 1;
        return { starred: true };
      },
      openExternal: async (url) => void opened.push(url),
    });
    if (step !== 4) {
      await settle();
      await go(4);
    }
    const footer = [...document.querySelectorAll('.onboarding-dialog > footer button')];
    assert.deepEqual(
      footer.map((entry) => entry.textContent.trim()),
      ['Back', 'Start']
    );
    assert.equal(footer[1].classList.contains('primary'), true);
    assert.match(document.body.textContent, /Thank you for the star/);
    assert.equal(probes, expectedProbes);
    await click(footer[1]);
    assert.equal(completed(), 1);
    assert.equal(starCalls, 0);
    assert.deepEqual(opened, []);
  });
}

test('Escape closes the skip confirmation when its close label is translated', async (t) => {
  const { default: i18next } = await import('../i18n.ts');
  i18next.addResourceBundle('ko', 'translation', { 'Close skip confirmation': '건너뛰기 확인 닫기' });
  await i18next.changeLanguage('ko');
  t.after(() => i18next.changeLanguage('en'));
  await mount(t);
  await click(document.querySelector('.onboarding-top-actions button[aria-label="Skip setup"]'));
  assert.ok(document.querySelector('[data-settings-nested-dialog]'), 'the skip confirmation is open');
  await act(async () =>
    document.activeElement.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })
    )
  );
  assert.equal(document.querySelector('[data-settings-nested-dialog]'), null, 'Escape closed it');
  assert.ok(document.querySelector('.onboarding-dialog'), 'the wizard stays open');
});

test('API provider detail from the backend is shown literally even when it matches a catalog key', async (t) => {
  const { default: i18next } = await import('../i18n.ts');
  i18next.addResourceBundle('ko', 'translation', { History: 'HISTORY-KO', 'API key required': 'KEY-KO' });
  await i18next.changeLanguage('ko');
  t.after(() => i18next.changeLanguage('en'));
  await mount(t, {
    step: 2,
    reads: {
      getProviderSetup: {
        api: [
          { id: 'custom:a', name: 'A', detail: 'History', authenticated: false },
          { id: 'custom:b', name: 'B', authenticated: false },
        ],
        oauth: [],
      },
    },
  });
  const states = [...document.querySelectorAll('.onboarding-provider-state')].map((entry) => entry.textContent);
  assert.deepEqual(states, ['History', 'KEY-KO']);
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

test('a pending follow stops at unmount', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let reads = 0;
  const root = createRoot(document.createElement('div'));
  const api = {
    readCapabilities: async (requests) => {
      reads += 1;
      return requests.map(({ capability }) => ({
        ok: true,
        value: capability === 'getProviderSetup' ? { pendingSecrets: true, api: [], oauth: [] } : profile,
      }));
    },
    invokeCapability: async () => ({ value: {} }),
  };
  await act(async () => root.render(React.createElement(OnboardingWizard, { api, onDone() {} })));
  await act(async () => new Promise((resolve) => setImmediate(resolve)));
  await act(async () => root.unmount());
  await act(async () => t.mock.timers.tick(10_000));
  assert.equal(reads, 1);
});

test('a provider with real credentials shows Connected at once without another read', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let reads = 0;
  await mount(t, {
    step: 2,
    readCapabilities: async (requests) =>
      requests.map(({ capability }) => {
        if (capability === 'getProviderSetup') reads += 1;
        return {
          ok: true,
          value:
            capability === 'getProviderSetup'
              ? { api: [{ id: 'gemini', name: 'Gemini API', authenticated: true, stored: true }], oauth: [] }
              : profile,
        };
      }),
  });
  assert.match(document.body.textContent, /Connected/);
  assert.ok(button('Replace'));
  await act(async () => t.mock.timers.tick(10_000));
  assert.equal(reads, 1);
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

for (const event of ['focus', 'mixdog:remote-reconnected', 'poll']) {
  test(`SSH onboarding updates desktop availability on ${event}`, async (t) => {
    let connected = false;
    let poll;
    if (event === 'poll') {
      const schedule = window.setInterval.bind(window);
      t.mock.method(window, 'setInterval', (callback, ms, ...args) => {
        if (ms === 7_000) {
          poll = callback;
          return 700007;
        }
        return schedule(callback, ms, ...args);
      });
    }
    const reads = [];
    await mount(t, {
      step: 2,
      readCapabilities: async (requests) =>
        requests.map(({ capability, args }) => {
          reads.push({ capability, args });
          return {
            ok: true,
            value:
              capability === 'getProviderSetup'
                ? {
                    managedByClient: true,
                    unavailable: !connected,
                    oauth: connected ? [{ id: 'anthropic-oauth', name: 'Anthropic OAuth', usable: true }] : [],
                  }
                : profile,
          };
        }),
    });
    assert.match(document.body.textContent, /Connect the desktop to view its providers/);
    connected = true;
    await act(async () => {
      if (event === 'poll') {
        assert.ok(poll);
        poll();
      } else window.dispatchEvent(new window.Event(event));
    });
    assert.match(document.body.textContent, /Anthropic OAuth/);
    assert.doesNotMatch(document.body.textContent, /Connect the desktop to view its providers/);
    assert.deepEqual(reads.at(-1), { capability: 'getProviderSetup', args: [{ force: true }] });
    assert.equal(document.querySelector('input[type="password"]'), null);
  });
}

const REPO_URL = 'https://github.com/tribgames/mixdog';
const footerButtons = () => [...document.querySelectorAll('.onboarding-dialog > footer button')];

test('Star + Start finishes immediately when signed out while opening the repository stays unresolved', async (t) => {
  const opened = [];
  let starCalls = 0;
  const { calls, completed } = await mount(t, {
    step: 4,
    githubStarStatus: async () => ({ available: false, starred: false }),
    starGithub: async () => ({ starred: Boolean(++starCalls) }),
    openExternal: (url) => {
      opened.push(url);
      return new Promise(() => {});
    },
  });
  const buttons = footerButtons();
  assert.deepEqual(
    buttons.map((entry) => entry.textContent.trim()),
    ['Back', 'Start', 'Star + Start']
  );
  assert.equal(buttons[1].classList.contains('primary'), false);
  assert.equal(buttons[2].classList.contains('primary'), true);
  assert.equal(buttons[2].classList.contains('onboarding-star-start'), true);
  assert.equal(buttons[2].getAttribute('aria-label'), 'Star + Start (GitHub)');
  assert.equal(buttons[2].querySelector('svg')?.getAttribute('fill'), 'none');
  assert.ok(![...document.querySelectorAll('button')].some((entry) => entry.textContent.trim() === 'Open on GitHub'));

  await click(buttons[2]);
  assert.deepEqual(opened, [REPO_URL]);
  assert.equal(starCalls, 0);
  assert.deepEqual(calls.at(-1), { capability: 'skipOnboarding', args: [] });
  assert.equal(completed(), 1);
  assert.equal(window.localStorage.getItem('mixdog.onboarding.step'), null);
  assert.equal(readGithubStarred(), false);
});

for (const [label, overrides, expectOpen] of [
  ['offline probe failure', { githubStarStatus: () => Promise.reject(new Error('offline')) }, true],
  ['probe still pending', { githubStarStatus: () => new Promise(() => {}) }, true],
  ['missing bridge', { githubStarStatus: undefined, starGithub: undefined, openExternal: undefined }, false],
  [
    'openExternal rejected',
    { githubStarStatus: async () => ({ available: false, starred: false }), reject: true },
    true,
  ],
]) {
  test(`Star + Start finishes immediately on ${label}`, async (t) => {
    const opened = [];
    let starCalls = 0;
    const { reject, ...rest } = overrides;
    const { completed } = await mount(t, {
      step: 4,
      starGithub: async () => ({ starred: Boolean(++starCalls) }),
      openExternal: async (url) => {
        opened.push(url);
        if (reject) throw new Error('blocked');
      },
      ...rest,
    });
    await click(button('Star + Start'));
    await settle();
    assert.equal(completed(), 1);
    assert.equal(starCalls, 0);
    assert.equal(readGithubStarred(), false);
    assert.deepEqual(opened, expectOpen ? [REPO_URL] : []);
  });
}

for (const [label, settleStar] of [
  ['returns starred false', (deferred) => deferred.resolve({ starred: false })],
  ['rejects', (deferred) => deferred.reject(new Error('gh failed'))],
]) {
  test(`Star + Start finishes immediately and opens the repository when starGithub ${label}`, async (t) => {
    const starring = Promise.withResolvers();
    const opened = [];
    const { completed } = await mount(t, {
      step: 4,
      unmountOnDone: true,
      githubStarStatus: async () => ({ available: true, starred: false }),
      starGithub: () => starring.promise,
      openExternal: async (url) => void opened.push(url),
    });
    await click(button('Star + Start'));
    assert.equal(completed(), 1);
    assert.deepEqual(opened, []);
    await act(async () => settleStar(starring));
    await settle();
    assert.equal(readGithubStarred(), false);
    assert.deepEqual(opened, [REPO_URL]);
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

test('retry re-attempts starGithub after star, fallback launch, and completion all fail', async (t) => {
  let starAttempts = 0;
  let openAttempts = 0;
  let skipAttempts = 0;
  const { completed } = await mount(t, {
    step: 4,
    githubStarStatus: async () => ({ available: true, starred: false }),
    starGithub: async () => {
      if (++starAttempts === 1) throw new Error('gh failed');
      return { starred: true };
    },
    openExternal: () => (++openAttempts === 1 ? Promise.reject(new Error('blocked')) : Promise.resolve()),
    invokeCapability: async ({ capability }) => {
      if (capability === 'skipOnboarding' && ++skipAttempts === 1) throw new Error('daemon busy');
      return { value: {} };
    },
  });
  await click(button('Star + Start'));
  await settle();
  assert.equal(completed(), 0);
  await click(button('Star + Start'));
  await settle();
  assert.equal(completed(), 1);
  assert.equal(starAttempts, 2);
  assert.equal(openAttempts, 1);
  assert.equal(readGithubStarred(), true);
});

for (const [label, detail] of [
  ['keyboard', 0],
  ['intentional single click', 1],
]) {
  test(`double-clicking Git Next does not trigger Star + Start, while ${label} does`, async (t) => {
    let starCalls = 0;
    const opened = [];
    const { completed } = await mount(t, {
      step: 3,
      githubStarStatus: async () => ({ available: true, starred: false }),
      starGithub: async () => ({ starred: Boolean(++starCalls) }),
      openExternal: async (url) => void opened.push(url),
    });
    await settle();
    const fire = (target, count) =>
      act(async () => target.dispatchEvent(new window.MouseEvent('click', { bubbles: true, detail: count })));
    await fire(button('Next'), 1);
    await fire(button('Star + Start'), 2);
    assert.equal(completed(), 0);
    assert.equal(starCalls, 0);
    assert.deepEqual(opened, []);
    await fire(button('Star + Start'), detail);
    assert.equal(completed(), 1);
    assert.equal(starCalls, 1);
  });
}

for (const [label, order, expectedStars] of [
  ['Star + Start first', (start, starStart) => [starStart, starStart, start], 1],
  ['Start first', (start, starStart) => [start, starStart], 0],
]) {
  test(`rapid final-footer clicks (${label}) avoid duplicate completion or star effects`, async (t) => {
    const skip = Promise.withResolvers();
    let skipCalls = 0;
    let starCalls = 0;
    const { completed } = await mount(t, {
      step: 4,
      githubStarStatus: async () => ({ available: true, starred: false }),
      starGithub: async () => ({ starred: Boolean(++starCalls) }),
      invokeCapability: ({ capability }) =>
        capability === 'skipOnboarding' && ++skipCalls ? skip.promise : Promise.resolve({ value: {} }),
    });
    const start = button('Start');
    const starStart = button('Star + Start');
    await act(async () => {
      for (const target of order(start, starStart)) target.click();
    });
    await act(async () => skip.resolve({ value: {} }));
    await click(starStart);
    assert.equal(skipCalls, 1);
    assert.equal(starCalls, expectedStars);
    assert.equal(completed(), 1);
  });
}

test('entering the final step after signing in refreshes gh availability for Star + Start', async (t) => {
  let probes = 0;
  let starCalls = 0;
  const opened = [];
  await mount(t, {
    step: 3,
    githubStarStatus: async () => ({ available: ++probes > 1, starred: false }),
    starGithub: async () => ({ starred: Boolean(++starCalls) }),
    openExternal: async (url) => void opened.push(url),
  });
  await settle();
  await go(4);
  await settle();
  await click(button('Star + Start'));
  assert.equal(probes, 2);
  assert.equal(starCalls, 1);
  assert.deepEqual(opened, []);
});

test('final step renders translated copy and composed Star + Start label', async (t) => {
  const { default: i18next } = await import('../i18n.ts');
  i18next.addResourceBundle(
    'ko',
    'translation',
    {
      'You’re all set!': '준비가 모두 끝났습니다!',
      'Your preferences are set. You can change them later in Settings.':
        '기본 설정을 마쳤습니다. 나중에 설정에서 바꿀 수 있습니다.',
      Back: '뒤로',
      Star: '스타',
      Start: '시작',
    },
    true,
    true
  );
  await i18next.changeLanguage('ko');
  t.after(() => i18next.changeLanguage('en'));
  await mount(t, { step: 4 });
  assert.equal(document.querySelector('h1').textContent.trim(), '준비가 모두 끝났습니다!');
  assert.equal(
    document.querySelector('.onboarding-complete-desc').textContent.trim(),
    '기본 설정을 마쳤습니다. 나중에 설정에서 바꿀 수 있습니다.'
  );
  assert.deepEqual(
    footerButtons().map((entry) => entry.textContent.trim()),
    ['뒤로', '시작', '스타 + 시작']
  );
  assert.equal(footerButtons()[2].getAttribute('aria-label'), '스타 + 시작 (GitHub)');
});
