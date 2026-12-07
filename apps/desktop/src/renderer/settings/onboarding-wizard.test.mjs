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
const { readGithubStarred } = await import('./github-star-storage.ts');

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

async function mount(t, { step = 0, reads = {}, ...overrides } = {}) {
  window.localStorage.clear();
  window.localStorage.setItem('mixdog.onboarding.step', String(step));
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
  t.after(async () => {
    await act(async () => root.unmount());
  });
  await act(async () =>
    root.render(
      React.createElement(OnboardingWizard, {
        api,
        onDone: () => {
          completed += 1;
        },
      })
    )
  );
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

test('the wizard is profile, appearance, providers, Git, and star, and Finish marks onboarding done', async (t) => {
  const { calls, completed } = await mount(t);
  assert.equal(document.querySelectorAll('.onboarding-progress-bar').length, 5);
  await go(4);
  assert.match(document.querySelector('h1').textContent, /One last thing/);
  await click(button('Finish'));
  assert.deepEqual(calls.at(-1), { capability: 'skipOnboarding', args: [] });
  assert.equal(completed(), 1);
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

test('a star given from the wizard is remembered like the About panel does', async (t) => {
  await mount(t, {
    step: 4,
    githubStarStatus: async () => ({ available: true, starred: false }),
    starGithub: async () => ({ starred: true }),
  });
  const actions = document.querySelectorAll('.onboarding-card-actions button');
  await click(actions[actions.length - 1]);
  assert.equal(readGithubStarred(), true);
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

async function mountSignedInGit(t, { config, fail = false }) {
  const writes = [];
  const account = { login: 'tester', name: 'Test User', email: 'test@example.com' };
  await mount(t, {
    step: 3,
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

test('a star confirmed while earlier steps are open shows Starred at once on the last step', async (t) => {
  let probes = 0;
  await mount(t, {
    githubStarStatus: async () => {
      probes += 1;
      return { available: true, starred: true };
    },
  });
  await settle();
  await go(4);
  assert.ok(button('Starred').disabled);
  assert.equal(probes, 1);
});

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
