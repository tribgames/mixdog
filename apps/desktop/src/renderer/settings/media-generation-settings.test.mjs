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
