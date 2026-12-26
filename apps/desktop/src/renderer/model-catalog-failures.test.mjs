// A connected provider whose model list failed says why, in the UI language,
// in Model management instead of an empty 0 / 0 list.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Node', 'HTMLElement', 'navigator'],
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
after(restore);

const { createRoot } = await import('react-dom/client');
const { default: i18n } = await import('./i18n');
const { ModelManagementCard, modelManagementProviders } = await import('./settings/model-management-panel.tsx');
i18n.addResourceBundle(
  'ko',
  'translation',
  JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'))
);

const AUTH_FAILED = '프로바이더 인증에 실패했습니다';
const CHECK_KEY = '로그인 상태나 API 키를 확인하고 다시 시도해 주세요.';

const setup = {
  api: [
    { id: 'deepseek', name: 'DeepSeek API', authenticated: true },
    { id: 'xai', name: 'xAI API', authenticated: true },
    { id: 'openai', name: 'OpenAI', authenticated: true },
    { id: 'opencode-go', name: 'OpenCode Go', authenticated: true },
  ],
  oauth: [],
  local: [],
};

// What the model list read answers with its rows: the told reasons, as the core states them.
const failures = {
  deepseek: {
    message: 'deepseek models 401: This API key has expired.',
    errorKind: { kind: 'auth', code: 'api_key_expired', status: 401, retryAfterMs: null, resetAt: null },
  },
  xai: {
    message: 'xai models 403: Your team has used all available credits.',
    errorKind: { kind: 'permission', code: 'permission-denied', status: 403, retryAfterMs: null, resetAt: null },
  },
};

/** How each listing ended, as one read states it with its rows. */
function state(complete, failed) {
  return { complete: new Set(complete), failed: new Map(Object.entries(failed)) };
}

/** The dialog as the page has it, taken down again. */
function card(providerId, catalogState, props = {}) {
  const provider = modelManagementProviders({ providerSetup: setup, models: [], catalogState }).find(
    (row) => row.id === providerId
  );
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  act(() =>
    root.render(
      React.createElement(ModelManagementCard, {
        provider,
        inUse: '',
        refreshing: false,
        onRefresh() {},
        async onSave() {},
        onClose() {},
        ...props,
      })
    )
  );
  const markup = document.body.innerHTML;
  act(() => root.unmount());
  host.remove();
  return markup;
}

test('Model management explains an empty list in Korean instead of "No matching models"', async () => {
  await i18n.changeLanguage('ko');
  try {
    const providers = modelManagementProviders({
      providerSetup: setup,
      models: [],
      catalogState: state(['openai'], failures),
    });
    assert.deepEqual(
      providers.map((row) => [row.id, row.models.length, row.catalogError != null]),
      [
        ['deepseek', 0, true],
        ['xai', 0, true],
        ['openai', 0, false],
        ['opencode-go', 0, false],
      ]
    );
    const answered = state(['openai'], failures);
    const auth = card('deepseek', answered);
    assert.ok(auth.includes(AUTH_FAILED), auth);
    assert.ok(auth.includes(CHECK_KEY));
    assert.equal(auth.includes('일치하는 모델이 없습니다'), false);
    const denied = card('xai', answered);
    assert.ok(denied.includes('이 리소스에 대한 접근 권한이 없습니다.'), denied);
    assert.equal(denied.includes('일치하는 모델이 없습니다'), false);
    // A provider that answered with nothing keeps the ordinary empty state.
    assert.ok(card('openai', answered).includes('일치하는 모델이 없습니다'));
  } finally {
    await i18n.changeLanguage('en');
  }
});

// an empty list reads as loading only while its listing has not answered; one that answered with a cause that
// passes says it could not load them (asked again on its own), never loading without end and never "No matching models."
test('Model management shows an empty list as loading only until its listing answers', () => {
  const pending = card('openai', state(['deepseek'], {}));
  assert.ok(pending.includes('Loading models…'), pending);
  assert.equal(pending.includes('No matching models.'), false);
  const passing = card('openai', state([], { openai: null }));
  assert.ok(passing.includes("Couldn't load models"), passing);
  assert.equal(passing.includes('Loading models…') || passing.includes('No matching models.'), false);
  // Once the provider answered with nothing, the ordinary empty state; a told failure keeps its notice.
  assert.ok(card('openai', state(['openai'], {})).includes('No matching models.'));
  assert.equal(card('deepseek', state([], failures)).includes('Loading models…'), false);
});

// a v1.5.0 daemon states its listing failures with the provider setup, not with the rows. A newer desktop
// connected to it shows that reason, never an empty list loading without end.
test('Model management reads the reason a v1.5.0 host states with its provider setup', () => {
  const legacySetup = {
    ...setup,
    api: setup.api.map((row) => (row.id === 'deepseek' ? { ...row, catalogError: failures.deepseek } : row)),
  };
  const providers = modelManagementProviders({
    providerSetup: legacySetup,
    models: [],
    catalogState: { complete: new Set(['openai']), failed: null },
  });
  const byId = Object.fromEntries(providers.map((row) => [row.id, row]));
  assert.equal(byId.deepseek.catalogError != null, true);
  assert.deepEqual(
    ['deepseek', 'xai'].map((id) => [byId[id].loading, byId[id].unloaded]),
    [
      [false, false],
      [false, false],
    ]
  );
});

test('Model management shows providers as loading until the first listing read answers', async () => {
  const { modelManagementCatalogUnread, readModelManagementCatalog, heldModelManagementCatalogState } = await import(
    './model-catalog-cache.ts'
  );
  let answer;
  const api = { invokeCapability: () => new Promise((resolve) => (answer = resolve)) };
  const read = readModelManagementCatalog(api, false);
  const rows = () =>
    modelManagementProviders({
      providerSetup: setup,
      models: [],
      catalogState: heldModelManagementCatalogState(api),
      catalogUnread: modelManagementCatalogUnread(api),
    }).map((row) => row.loading);
  assert.deepEqual(rows(), [true, true, true, true]);
  await Promise.resolve();
  answer({ ok: true, value: { models: [], completeProviders: ['openai'], failedProviders: {} } });
  await read;
  await Promise.resolve();
  // Only OpenAI's listing has ended; the others are still on their way.
  assert.deepEqual(rows(), [true, true, false, true]);
});

// a told reason the app has no copy of its own for is headed by what failed, its own text kept behind
// "Show details" instead of standing as an untranslated headline, and a sign-in remedy offers the Providers page.
test('Model management heads an unworded reason with what failed and offers the sign-in it needs', () => {
  const config = {
    'opencode-go': {
      message: 'model listing is not JSON: expected value at line 1 column 1',
      errorKind: { kind: 'invalid_request', code: '', status: 0, retryAfterMs: null, resetAt: null },
    },
  };
  const told = card('opencode-go', state([], config));
  assert.ok(told.includes("Couldn't load models"), told);
  assert.ok(told.includes('Show details'), told);
  assert.equal(told.includes('model listing is not JSON'), false, told);
  assert.equal(told.includes('Something went wrong.'), false);
  assert.equal(told.includes('>Sign in<'), false, 'no sign-in for a config the console fixes');
  const signedOut = card('deepseek', state([], failures), { onOpenProviders() {} });
  assert.ok(signedOut.includes('>Sign in<'), signedOut);
  assert.equal(
    card('deepseek', state([], failures)).includes('>Sign in<'),
    false,
    'only where the host has a Providers page'
  );
});

// an address that nothing answers at offers the Providers page, where the provider's address is set.
// a console that lists no usable model reads as a short headline with its next step, in the app's own copy.
test('Model management words a console with no models as a headline and its next step', () => {
  const none = {
    'opencode-go': {
      message:
        'Your account is connected, but this OpenCode workspace has no available OpenCode Go models. Check its setup in the OpenCode console, then refresh models.',
      errorKind: { kind: 'invalid_request', code: 'console_no_models', status: 0, retryAfterMs: null, resetAt: null },
    },
  };
  const told = card('opencode-go', state([], none));
  assert.ok(told.includes('No models are available.'), told);
  assert.ok(told.includes('Check the setup in the OpenCode console, then refresh.'), told);
  assert.equal(told.includes('Your account is connected'), false, told);
});

test('Model management offers the Providers page for an address that refuses the connection', () => {
  const refusal = {
    openai: {
      message: 'Could not connect to the server (ECONNREFUSED)',
      errorKind: { kind: 'transient', code: 'ECONNREFUSED', status: 0, retryAfterMs: null, resetAt: null },
    },
  };
  const refused = card('openai', state([], refusal), { onOpenProviders() {} });
  assert.ok(refused.includes('>Providers<'), refused);
  assert.equal(refused.includes('>Sign in<'), false, refused);
});
