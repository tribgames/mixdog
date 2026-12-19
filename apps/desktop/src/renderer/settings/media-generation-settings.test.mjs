import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement', 'Event'],
  actEnvironment: false,
});
globalThis.getComputedStyle = dom.window.getComputedStyle.bind(dom.window);
globalThis.requestAnimationFrame = dom.window.requestAnimationFrame.bind(dom.window);
globalThis.cancelAnimationFrame = dom.window.cancelAnimationFrame.bind(dom.window);
globalThis.React = React;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { userAgent: 'Windows' } });
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };

const { createRoot } = await import('react-dom/client');
const { BuiltInFeaturesPanel } = await import('./built-in-features-panel.tsx');
const { useMediaGeneration } = await import('./media-generation-settings.tsx');

const spec = (models) => ({ defaultModel: models[0].id, models, controls: {} });
const LANES = [
  {
    id: 'grok-oauth',
    label: 'Grok Imagine',
    authType: 'oauth',
    authProvider: 'grok-oauth',
    authenticated: true,
    supportedKinds: ['image', 'video'],
    kinds: ['image', 'video'],
    image: spec([{ id: 'grok-imagine-image', label: 'Grok Imagine Image' }]),
    video: spec([{ id: 'grok-imagine-video', label: 'Grok Imagine Video' }]),
  },
  {
    id: 'openai-oauth',
    label: 'OpenAI Images',
    authType: 'oauth',
    authProvider: 'openai-oauth',
    authenticated: true,
    supportedKinds: ['image'],
    kinds: ['image'],
    image: spec([{ id: 'gpt-image-2', label: 'GPT Image 2' }]),
    video: null,
  },
  {
    id: 'antigravity-oauth',
    label: 'Google Antigravity',
    authType: 'oauth',
    authProvider: 'antigravity-oauth',
    authenticated: false,
    supportedKinds: ['image'],
    kinds: [],
    image: null,
    video: null,
  },
];

const READS = ['listMediaLanes', 'getMediaPins', 'getProviderAccounts'];

function fakeApi({ pins = { image: null, video: null }, accounts = {}, lanes = LANES } = {}) {
  const saved = [];
  const writes = [];
  const state = { ...pins };
  return {
    saved,
    writes,
    async invokeCapability({ capability, args }) {
      if (!READS.includes(capability)) writes.push(capability);
      if (capability === 'listMediaLanes') return { value: lanes };
      if (capability === 'getMediaPins') return { value: { ...state } };
      if (capability === 'getProviderAccounts') return { value: { accounts: accounts[args[0]] ?? [] } };
      if (capability === 'setMediaPin') {
        const [{ kind, lane, model, account }] = args;
        saved.push(args[0]);
        state[kind] = lane ? { kind, lane, model, account } : null;
        return { value: state[kind] };
      }
      return { value: {} };
    },
  };
}

async function mount(api) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () =>
    root.render(
      React.createElement(BuiltInFeaturesPanel, {
        api,
        data: { toolModules: { media: { enabled: true, installed: true } } },
        snapshot: {},
        pending: '',
        run: async () => ({}),
      })
    )
  );
  await act(async () => document.querySelector('[data-built-in-feature="media"]').click());
  await act(async () => {});
  return {
    async dispose() {
      await act(async () => root.unmount());
      host.remove();
      document.body.replaceChildren();
    },
  };
}

const click = (node) => act(async () => node.click());
const KIND_LABEL = { image: 'Image', video: 'Video', audio: 'Audio' };
const trigger = (kind) => document.querySelector(`button[aria-label="${KIND_LABEL[kind]} · Default generator"]`);
const accountSelect = (kind) => document.querySelector(`button[aria-label="${KIND_LABEL[kind]} · Account"]`);
const optionRows = () => [...document.querySelectorAll('.model-option-row')];
const name = (row) => row.querySelector('strong').textContent;
const pressEscape = () =>
  act(async () =>
    (document.activeElement ?? document.body).dispatchEvent(
      new dom.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })
    )
  );
const dialog = () => document.querySelector('[role="dialog"]');

test('media is listed after Office, and its dialog offers an image and a video default on Auto', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () =>
    root.render(
      React.createElement(BuiltInFeaturesPanel, {
        api: fakeApi(),
        data: { toolModules: {} },
        snapshot: {},
        pending: '',
        run: async () => ({}),
      })
    )
  );
  const ids = [...document.querySelectorAll('[data-built-in-feature]')].map((node) =>
    node.getAttribute('data-built-in-feature')
  );
  assert.equal(ids[ids.indexOf('office') + 1], 'media');
  await act(async () => root.unmount());
  host.remove();
});

test('the button opens the catalog itself: Auto first, grouped by provider, a signed-out provider muted', async () => {
  const api = fakeApi();
  const view = await mount(api);
  try {
    assert.deepEqual(
      ['image', 'video'].map((kind) => trigger(kind).textContent),
      ['Auto (last used)', 'Auto (last used)']
    );
    assert.equal(accountSelect('image'), null, 'no account select while the generator is Auto');
    await click(trigger('image'));
    assert.equal(
      document.activeElement,
      document.querySelector('.model-catalog-panel .model-search input'),
      'the catalog opens on its search'
    );
    const rows = optionRows();
    assert.equal(name(rows[0]), 'Auto (last used)');
    assert.match(rows[0].textContent, /Uses the generator last used\./);
    assert.equal(rows[0].getAttribute('aria-checked'), 'true');
    const labels = rows.map(name);
    assert.ok(
      labels.indexOf('Grok Imagine Image') < labels.indexOf('GPT Image 2'),
      'catalog order without ChatGPT-first privilege'
    );
    const signedOut = rows.find((row) => name(row) === 'Google Antigravity');
    assert.match(signedOut.textContent, /Sign-in required/);
    assert.equal(signedOut.disabled, true);
    await click(signedOut);
    assert.deepEqual(api.saved, [], 'a signed-out provider cannot be pinned');
  } finally {
    await view.dispose();
  }
});

test('gateway image lanes group under their provider name and icon and can be pinned', async () => {
  const gateway = (id, label, models) => ({
    id,
    label,
    authType: 'api-key',
    authProvider: id,
    authenticated: true,
    supportedKinds: ['image'],
    kinds: ['image'],
    image: spec(models),
    video: null,
  });
  const api = fakeApi({
    lanes: [
      gateway('openrouter', 'OpenRouter', [{ id: 'qwen/qwen-image-2.1-turbo', label: 'Qwen Image 2.1 Turbo' }]),
      gateway('nano-gpt', 'NanoGPT', [
        { id: 'openai/gpt-image-2.5/sunburst/text-to-image', label: 'GPT Image 2.5 Sunburst' },
      ]),
    ],
  });
  const view = await mount(api);
  try {
    await click(trigger('image'));
    const groups = [...document.querySelectorAll('.model-group--provider h3')].map((heading) => [
      heading.querySelector('svg').getAttribute('data-provider-icon'),
      heading.textContent,
    ]);
    assert.deepEqual(groups, [
      ['openrouter', 'OpenRouterAPI key'],
      ['synthetic', 'NanoGPTAPI key'],
    ]);
    await click(optionRows().find((row) => name(row) === 'GPT Image 2.5 Sunburst'));
    assert.deepEqual(api.saved, [
      { kind: 'image', lane: 'nano-gpt', model: 'openai/gpt-image-2.5/sunburst/text-to-image', account: '' },
    ]);
  } finally {
    await view.dispose();
  }
});

test('a slow gateway catalog lists as loading, re-polls until its models land, and a failure offers Retry', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(dom.window, 'setTimeout', (...args) => globalThis.setTimeout(...args));
  t.mock.method(dom.window, 'clearTimeout', (id) => globalThis.clearTimeout(id));
  const nano = {
    id: 'nano-gpt',
    label: 'NanoGPT',
    authType: 'api-key',
    authProvider: 'nano-gpt',
    authenticated: true,
    supportedKinds: ['image'],
    kinds: [],
    image: null,
    video: null,
  };
  const loaded = {
    ...nano,
    kinds: ['image'],
    image: spec([{ id: 'hidream', label: 'HiDream' }]),
  };
  const failed = {
    ...nano,
    catalogErrorCode: 'MEDIA_CATALOG_TIMEOUT',
    catalogError: 'NanoGPT (API key): Model catalog request timed out. Retry after checking the connection.',
  };
  let nanoState = { ...nano, catalogPending: true };
  const laneCalls = [];
  const api = fakeApi();
  const base = api.invokeCapability;
  api.invokeCapability = async (request) => {
    if (request.capability !== 'listMediaLanes') return base(request);
    laneCalls.push(request.args);
    return { value: [LANES[1], nanoState] };
  };
  const imageRows = async () => {
    await click(trigger('image'));
    const rows = optionRows().map((row) => ({ name: name(row), text: row.textContent, disabled: row.disabled }));
    await pressEscape();
    return rows;
  };
  const retryButton = () =>
    [...document.querySelectorAll('[data-media-generation] button')].find((button) => button.textContent === 'Retry');
  const advance = (ms) =>
    act(async () => {
      t.mock.timers.tick(ms);
      await new Promise((resolve) => setImmediate(resolve));
    });

  const view = await mount(api);
  try {
    assert.ok(laneCalls[0]?.[0]?.budgetMs > 0, 'the dialog bounds the listing so one slow catalog cannot hold it');
    let rows = await imageRows();
    assert.ok(
      rows.some((row) => row.name === 'GPT Image 2' && !row.disabled),
      'the ready provider stays choosable'
    );
    const loading = rows.find((row) => row.text.includes('NanoGPT'));
    assert.ok(loading, 'the slow provider is listed instead of vanishing');
    assert.match(loading.text, /Loading models…/);
    assert.equal(loading.disabled, true);

    nanoState = loaded;
    await advance(1_000);
    assert.ok(laneCalls.length >= 2, 'a pending catalog is polled again');
    rows = await imageRows();
    assert.ok(
      rows.some((row) => row.name === 'HiDream' && !row.disabled),
      'the late models become choosable'
    );
    const settled = laneCalls.length;
    await advance(1_200);
    assert.equal(laneCalls.length, settled, 'polling stops once every catalog answered');
    assert.equal(retryButton(), undefined, 'no Retry while every catalog answered');
  } finally {
    await view.dispose();
  }

  nanoState = failed;
  const again = await mount(api);
  try {
    const rows = await imageRows();
    assert.match(rows.find((row) => row.text.includes('NanoGPT')).text, /Couldn't load models/);
    const section = document.querySelector('[data-media-generation]');
    assert.match(section.textContent, /The request timed out\. Try again\./);
    assert.doesNotMatch(section.textContent, /Model catalog request timed out/);
    await click(section.querySelector('.error-notice [aria-expanded]'));
    assert.match(section.querySelector('.error-notice pre').textContent, /Model catalog request timed out/);
    const calls = laneCalls.length;
    nanoState = loaded;
    await click(retryButton());
    assert.equal(laneCalls.length, calls + 1, 'Retry lists the catalogs again');
    assert.ok((await imageRows()).some((row) => row.name === 'HiDream' && !row.disabled));
    assert.doesNotMatch(document.querySelector('[data-media-generation]').textContent, /timed out/);
    assert.equal(retryButton(), undefined, 'Retry leaves once the catalog answered');
  } finally {
    await again.dispose();
  }
});

test('choosing a model writes only the Settings pin, shown as Studio shows it, and Auto clears it', async () => {
  const api = fakeApi();
  const view = await mount(api);
  try {
    await click(trigger('image'));
    await click(optionRows().find((row) => name(row) === 'GPT Image 2'));
    assert.deepEqual(api.saved, [{ kind: 'image', lane: 'openai-oauth', model: 'gpt-image-2', account: '' }]);
    assert.deepEqual(api.writes, ['setMediaPin'], 'the pin is the only thing written, never the last-used generator');
    assert.equal(document.querySelector('.model-catalog-panel'), null, 'a pick closes the catalog');
    assert.equal(trigger('image').textContent, 'GPT Image 2OpenAI Images', 'the model, then its provider');
    assert.equal(trigger('video').textContent, 'Auto (last used)', 'the other kind is untouched');

    await click(trigger('image'));
    const checked = optionRows().filter((row) => row.getAttribute('aria-checked') === 'true');
    assert.deepEqual(checked.map(name), ['GPT Image 2']);
    await click(optionRows()[0]);
    assert.deepEqual(api.saved.at(-1), { kind: 'image', lane: '', model: '', account: '' });
    assert.deepEqual(api.writes, ['setMediaPin', 'setMediaPin']);
    assert.equal(trigger('image').textContent, 'Auto (last used)');
  } finally {
    await view.dispose();
  }
});

test('Retry recovers a failed Media settings read without clearing saved defaults', async () => {
  for (const failedRead of ['listMediaLanes', 'getMediaPins']) {
    const api = fakeApi({
      pins: {
        image: { lane: 'openai-oauth', model: 'gpt-image-2', account: 'acc-2' },
        video: { lane: 'grok-oauth', model: 'grok-imagine-video', account: '' },
      },
      accounts: { 'openai-oauth': [{ id: 'acc-2', label: 'Work' }] },
    });
    const invoke = api.invokeCapability;
    let fail = true;
    api.invokeCapability = async (request) => {
      if (fail && request.capability === failedRead) throw new Error('Media read failed');
      return invoke(request);
    };
    const view = await mount(api);
    try {
      if (failedRead === 'getMediaPins') {
        assert.equal(trigger('image').disabled, true, 'an unknown default cannot be changed');
        assert.equal(trigger('image').textContent, 'Unavailable');
      } else {
        assert.equal(trigger('image').disabled, false, 'the known default can be changed while the catalog is out');
        assert.equal(trigger('image').textContent, 'gpt-image-2');
        await click(trigger('image'));
        assert.match(document.querySelector('.model-catalog-panel').textContent, /Couldn't load models/);
        await pressEscape();
      }
      const retry = [...document.querySelectorAll('[data-media-generation] button')].find(
        (button) => button.textContent === 'Retry'
      );
      assert.ok(retry, failedRead);
      fail = false;
      await click(retry);
      assert.equal(trigger('image').disabled, false, failedRead);
      assert.equal(trigger('video').disabled, false, failedRead);
      assert.equal(trigger('image').textContent, 'GPT Image 2OpenAI Images', failedRead);
      assert.equal(trigger('video').textContent, 'Grok Imagine VideoGrok Imagine', failedRead);
      assert.deepEqual(api.saved, []);
    } finally {
      await view.dispose();
    }
  }
});

test('saved defaults load into the triggers', async () => {
  const api = fakeApi({ pins: { image: null, video: { kind: 'video', lane: 'grok-oauth', model: '', account: '' } } });
  const view = await mount(api);
  try {
    assert.equal(
      trigger('video').textContent,
      'Grok Imagine VideoGrok Imagine',
      'an empty model shows the lane default'
    );
  } finally {
    await view.dispose();
  }
});

test('a provider with two or more accounts adds an account select beside the button, which writes the pin', async () => {
  const two = [
    { id: 'acc-1', label: 'Personal' },
    { id: 'acc-2', label: 'Work' },
  ];
  const pinned = { kind: 'image', lane: 'openai-oauth', model: 'gpt-image-2', account: '' };
  const single = await mount(fakeApi({ pins: { image: pinned, video: null }, accounts: { 'openai-oauth': [two[0]] } }));
  try {
    assert.equal(accountSelect('image'), null, 'one account → no account select');
  } finally {
    await single.dispose();
  }

  const api = fakeApi({ pins: { image: pinned, video: null }, accounts: { 'openai-oauth': two } });
  const view = await mount(api);
  try {
    assert.equal(accountSelect('image').textContent, 'Current account');
    assert.equal(accountSelect('video'), null, 'only the kind pinned to that provider offers it');
    await click(accountSelect('image'));
    const options = () => [...document.querySelectorAll('[role="option"]')];
    assert.deepEqual(
      options().map((row) => row.textContent),
      ['Current account', 'Personal', 'Work']
    );
    await click(options()[2]);
    assert.deepEqual(api.saved.at(-1), { kind: 'image', lane: 'openai-oauth', model: 'gpt-image-2', account: 'acc-2' });
    assert.deepEqual(api.writes, ['setMediaPin']);
    assert.equal(accountSelect('image').textContent, 'Work');
    assert.equal(trigger('image').textContent, 'GPT Image 2OpenAI Images');
  } finally {
    await view.dispose();
  }
});

test('a pinned account that no longer exists is shown as such, can be cleared, and is not carried to a new model', async () => {
  const personal = { id: 'acc-1', label: 'Personal' };
  const pinned = (account) => ({ kind: 'image', lane: 'openai-oauth', model: 'gpt-image-2', account });
  const sole = await mount(
    fakeApi({ pins: { image: pinned('acc-1'), video: null }, accounts: { 'openai-oauth': [personal] } })
  );
  try {
    assert.equal(accountSelect('image'), null, 'a pin naming the sole account needs no select');
  } finally {
    await sole.dispose();
  }

  const api = fakeApi({ pins: { image: pinned('acc-gone'), video: null }, accounts: { 'openai-oauth': [personal] } });
  const view = await mount(api);
  try {
    assert.equal(accountSelect('image').textContent, 'Account not found');
    await click(trigger('image'));
    await click(optionRows().find((row) => name(row) === 'GPT Image 2'));
    assert.deepEqual(api.saved, [{ kind: 'image', lane: 'openai-oauth', model: 'gpt-image-2', account: '' }]);
    assert.equal(accountSelect('image'), null, 'with the stale account dropped, the sole account needs no select');
  } finally {
    await view.dispose();
  }

  const clearing = fakeApi({
    pins: { image: pinned('acc-gone'), video: null },
    accounts: { 'openai-oauth': [personal] },
  });
  const again = await mount(clearing);
  try {
    await click(accountSelect('image'));
    const options = [...document.querySelectorAll('[role="option"]')];
    assert.deepEqual(
      options.map((row) => row.textContent),
      ['Current account', 'Personal']
    );
    await click(options[0]);
    assert.deepEqual(clearing.saved, [{ kind: 'image', lane: 'openai-oauth', model: 'gpt-image-2', account: '' }]);
  } finally {
    await again.dispose();
  }
});

test('a lane-default pin on a signed-out or still-loading lane names the lane once', async () => {
  const signedOut = await mount(
    fakeApi({ pins: { image: { kind: 'image', lane: 'antigravity-oauth', model: '', account: '' }, video: null } })
  );
  try {
    assert.equal(trigger('image').textContent, 'Google Antigravity');
  } finally {
    await signedOut.dispose();
  }

  const loadingLane = { ...LANES[1], kinds: [], image: null, catalogPending: true };
  const loading = await mount(
    fakeApi({
      lanes: [LANES[0], loadingLane],
      pins: { image: { kind: 'image', lane: 'openai-oauth', model: '', account: '' }, video: null },
    })
  );
  try {
    assert.equal(trigger('image').textContent, 'OpenAI Images');
  } finally {
    await loading.dispose();
  }
});

test('Escape with the catalog open closes only the catalog, back on its button; the next Escape closes the dialog', async () => {
  const view = await mount(fakeApi());
  try {
    await click(trigger('image'));
    await pressEscape();
    assert.equal(document.querySelector('.model-catalog-panel'), null, 'the catalog closes');
    assert.ok(dialog(), 'the Media dialog stays open');
    assert.equal(document.activeElement, trigger('image'), 'focus is back on the button');
    await pressEscape();
    assert.equal(dialog(), null, 'a second Escape closes the dialog');
  } finally {
    await view.dispose();
  }
});

test('the catalog opens under its button, its right edge on the button’s', async () => {
  const view = await mount(fakeApi());
  try {
    const field = trigger('image');
    field.getBoundingClientRect = () => ({ left: 700, right: 860, top: 200, bottom: 232, width: 160, height: 32 });
    await click(field);
    const panel = document.querySelector('.model-catalog-panel');
    assert.equal(panel.dataset.placement, 'below');
    assert.ok(Number.parseFloat(panel.style.top) >= 232, 'below the button');
    assert.equal(Number.parseFloat(panel.style.left) + Number.parseFloat(panel.style.width), 860);
  } finally {
    await view.dispose();
  }
});

const SAVE_GROK = { lane: 'grok-oauth', model: 'grok-imagine-image', account: '' };
const SAVE_OPENAI = { lane: 'openai-oauth', model: 'gpt-image-2', account: '' };

async function withSaveProbe(savedImagePin, body) {
  const replies = [];
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'listMediaLanes') return { value: LANES };
      if (capability === 'getMediaPins') return { value: { image: savedImagePin, video: null } };
      if (capability === 'setMediaPin') {
        return new Promise((resolve, reject) => replies.push({ pin: args[0], resolve, reject }));
      }
      return { value: {} };
    },
  };
  let data;
  function Probe() {
    data = useMediaGeneration(api, true);
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Probe)));
    await body({ replies, data: () => data });
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
}

test('a late reply to an older save does not undo the newer pick', () =>
  withSaveProbe(null, async ({ replies, data }) => {
    let first;
    let second;
    await act(async () => {
      first = data().save('image', SAVE_GROK);
      second = data().save('image', SAVE_OPENAI);
    });
    await act(async () => {
      replies[1].resolve({ value: { kind: 'image', ...SAVE_OPENAI } });
      await second;
    });
    await act(async () => {
      replies[0].resolve({ value: { kind: 'image', ...SAVE_GROK } });
      await first;
    });
    assert.equal(data().pins.image.lane, 'openai-oauth');
  }));

test('a failed latest save rolls back to what the host kept and a stale failure neither rolls back nor reports', () =>
  withSaveProbe(SAVE_OPENAI, async ({ replies, data }) => {
    let older;
    let latest;
    await act(async () => {
      older = data().save('image', SAVE_GROK);
      latest = data().save('image', null);
    });
    await act(async () => {
      replies[1].reject(new Error('host refused'));
      await latest;
    });
    assert.equal(data().pins.image?.lane, 'openai-oauth');
    assert.equal(data().error, 'host refused');
    await act(async () => {
      replies[0].reject(new Error('stale'));
      await older;
    });
    assert.equal(data().error, 'host refused');
  }));

test('an older save that lands after a failed newer one is shown', () =>
  withSaveProbe(SAVE_OPENAI, async ({ replies, data }) => {
    let older;
    let latest;
    await act(async () => {
      older = data().save('image', SAVE_GROK);
      latest = data().save('image', null);
    });
    await act(async () => {
      replies[1].reject(new Error('host refused again'));
      await latest;
    });
    await act(async () => {
      replies[0].resolve({ value: { kind: 'image', ...SAVE_GROK } });
      await older;
    });
    assert.equal(data().pins.image?.lane, 'grok-oauth');
  }));

async function checkPinRetry(failLatestBeforeRead) {
  const cachedPin = { lane: 'openai-oauth', model: 'gpt-image-2', account: '' };
  const hostPin = { lane: 'openai-oauth', model: 'gpt-image-2', account: 'work' };
  const saves = [];
  let finishRetry;
  let pinReads = 0;
  const api = {
    async invokeCapability({ capability }) {
      if (capability === 'listMediaLanes') return { value: LANES };
      if (capability === 'getMediaPins') {
        pinReads += 1;
        if (pinReads === 1) return { value: { image: cachedPin, video: null } };
        if (pinReads === 2) throw new Error('Media read failed');
        return new Promise((resolve) => {
          finishRetry = resolve;
        });
      }
      if (capability === 'setMediaPin') {
        return new Promise((_, reject) => saves.push(reject));
      }
      return { value: {} };
    },
  };
  let data;
  function Probe({ active }) {
    data = useMediaGeneration(api, active);
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const render = (active) => act(async () => root.render(React.createElement(Probe, { active })));
  try {
    await render(true);
    await render(false);
    await render(true);
    const older = { lane: 'openai-oauth', model: 'gpt-image-2', account: 'personal' };
    const newer = { lane: 'grok-oauth', model: 'grok-imagine-image', account: '' };
    await act(async () => {
      void data.save('image', older);
    });
    await act(async () => data.retry());
    await act(async () => {
      void data.save('image', newer);
    });
    const finishRead = () => act(async () => finishRetry({ value: { image: hostPin, video: null } }));
    const failSave = (index) => act(async () => saves[index](new Error('Save failed')));
    if (failLatestBeforeRead) {
      await failSave(1);
      await finishRead();
      assert.deepEqual(data.pins.image, hostPin, 'the retry is visible while the older save is still pending');
      await failSave(0);
    } else {
      await finishRead();
      assert.deepEqual(data.pins.image, newer);
      await failSave(0);
      assert.deepEqual(data.pins.image, newer);
      await failSave(1);
    }
    assert.deepEqual(data.pins.image, hostPin);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
}

test('a saved-default retry refreshes the rollback pin without replacing a pending edit', () => checkPinRetry(false));

test('a saved-default retry publishes the host pin after the latest save fails while an older save is pending', () =>
  checkPinRetry(true));

test('an unavailable ACP lane names its actual cause instead of Sign-in required', async () => {
  const api = fakeApi({
    lanes: [
      LANES[1],
      {
        id: 'acp-antigravity',
        label: 'Antigravity',
        authType: 'acp',
        authProvider: 'acp-antigravity',
        authenticated: false,
        unavailableReason: 'ACP agents are turned off in Settings.',
        supportedKinds: ['image'],
        kinds: [],
        image: null,
        video: null,
      },
    ],
  });
  const view = await mount(api);
  try {
    await click(trigger('image'));
    const row = optionRows().find((entry) => name(entry) === 'Antigravity');
    assert.ok(row, 'Antigravity row is listed');
    assert.equal(row.disabled, true);
    assert.ok(
      row.textContent.includes('ACP agents are turned off in Settings.'),
      `expected cause in row: ${row.textContent}`
    );
    assert.ok(!row.textContent.includes('Sign-in required'), `must not say Sign-in required: ${row.textContent}`);
  } finally {
    await view.dispose();
  }
});

test('a kind no signed-in provider makes has no default row, and with none signed in the section asks for a sign-in', async () => {
  const kinds = () => [...document.querySelectorAll('[data-media-kind]')].map((row) => row.dataset.mediaKind);
  const view = await mount(fakeApi());
  try {
    assert.deepEqual(kinds(), ['image', 'video']);
  } finally {
    await view.dispose();
  }
  const signedOut = await mount(
    fakeApi({ lanes: LANES.map((lane) => ({ ...lane, authenticated: false, kinds: [] })) })
  );
  try {
    assert.deepEqual(kinds(), []);
    assert.match(document.querySelector('[data-media-generation]').textContent, /Sign in to a provider that generates/);
  } finally {
    await signedOut.dispose();
  }
});
