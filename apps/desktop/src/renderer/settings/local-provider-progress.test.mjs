import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
    pretendToBeVisual: true,
  },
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
// Tool-module state reaches the panel as the core's `toolModules` section; a test pushes it through this source.
let pushSections = () => {};
let sectionRevision = 0;
window.mixdogDesktop = {
  setTitleBarDimmed() {},
  rendererDiagnostic() {},
  sections: {
    snapshot: async () => ({ status: 'ready', entries: [] }),
    subscribe: (listener) => {
      pushSections = listener;
      return () => {};
    },
  },
};
const { sectionStoreFor } = await import('../section-store.ts');
sectionStoreFor(window.mixdogDesktop);
const pushToolModules = (value) =>
  act(async () =>
    pushSections({
      kind: 'sections',
      changes: [
        {
          section: 'toolModules',
          key: null,
          entry: { section: 'toolModules', key: null, revision: ++sectionRevision, value },
        },
      ],
    })
  );

const { createRoot } = await import('react-dom/client');
const { BuiltInFeaturesPanel } = await import('./built-in-features-panel.tsx');

function status(overrides = {}) {
  return {
    available: true,
    installed: false,
    enabled: false,
    runtime: { installed: false },
    hardware: { gpu: { name: 'RTX 3090' } },
    models: [{ id: 'test-model', name: 'Test model', compatible: true, installed: false }],
    ...overrides,
  };
}

async function mount(api, initial, run) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  // This host supplies progress over the section feed.
  const render = async (localProvider) => {
    await pushToolModules({ localProvider });
    await act(async () =>
      root.render(
        React.createElement(BuiltInFeaturesPanel, {
          api: {
            invokeCapability: async ({ capability }) => {
              if (capability === 'getToolModuleSettings') return { value: { localProvider } };
              throw new Error(`Unsupported fixture read: ${capability}`);
            },
            ...api,
          },
          data: { toolModules: {} },
          snapshot: {},
          pending: '',
          run,
        })
      )
    );
  };
  await render(initial);
  await act(async () => document.querySelector('[data-built-in-feature="localProvider"]').click());
  return {
    render,
    async dispose() {
      await act(async () => root.unmount());
      await act(async () => {
        pushSections({ kind: 'replace', stage: 'begin' });
        pushSections({ kind: 'replace', stage: 'commit' });
      });
      host.remove();
    },
  };
}

const actionButton = (label) =>
  document.querySelector(`[data-feature-id="localProvider"] button[aria-label="${label}"]`);

test('reopened settings recover model progress from the pushed runtime state without issuing another install', async () => {
  const current = status({
    installed: true,
    enabled: true,
    runtime: { installed: true },
    installations: [{ phase: 'model', modelId: 'test-model', state: 'running', stage: 'verifying', percent: 99 }],
  });
  const mounted = await mount({}, current, () => assert.fail('must not restart the installation'));
  try {
    const progress = document.querySelector('[data-feature-id="localProvider"] [role="progressbar"]');
    assert.equal(progress?.getAttribute('aria-valuenow'), '99');
    assert.match(progress?.getAttribute('aria-valuetext'), /Test model/);
  } finally {
    await mounted.dispose();
  }
});

test('detail can stop the shared download, resume retained files and change idle release without reinstalling', async () => {
  let current = status({
    installed: true,
    runtime: { installed: true },
    idleTtlSeconds: 3600,
    installations: [{ jobId: 'download-job', phase: 'model', modelId: 'test-model', state: 'running', percent: 35 }],
  });
  const calls = [];
  const api = { readCapabilities: async () => [{ ok: true, value: { localProvider: current } }] };
  const mounted = await mount(api, current, async (capability, args) => {
    calls.push([capability, args]);
    return { localProvider: current };
  });
  try {
    // An installing model sits in the same table as installed ones, marked by its status.
    const row = () => document.querySelector('[data-extension-item="Test model"]');
    assert.match(row().textContent, /Installing 35%/);
    await act(async () => actionButton('Stop download').click());
    assert.deepEqual(calls[0], ['cancelLocalProviderInstallation', ['download-job']]);
    current = { ...current, installations: [{ phase: 'model', modelId: 'test-model', state: 'paused', percent: 35 }] };
    await mounted.render(current);
    assert.match(row().textContent, /Paused/);
    await act(async () => actionButton('Resume installation').click());
    assert.deepEqual(calls[1], ['startLocalProviderInstallation', ['model', 'test-model']]);
    await act(async () => actionButton('Discard').click());
    assert.equal(calls.length, 2);
    await act(async () => document.querySelector('[role="alertdialog"] button.is-danger').click());
    assert.deepEqual(calls.splice(2), [['discardLocalProviderInstallation', ['model', 'test-model']]]);
    current = {
      ...current,
      installations: [
        { phase: 'model', modelId: 'test-model', state: 'failed', error: '[local-provider] network connection lost' },
      ],
    };
    await mounted.render(current);
    // The failure reads as its status; the raw message waits in the pill's tooltip.
    assert.match(row().textContent, /Installation failed/);
    assert.doesNotMatch(row().textContent, /network connection lost/);
    assert.equal(row().querySelector('td[data-kind="status"]').title, 'network connection lost');
    assert.ok(actionButton('Retry'));
    const selector = document.querySelector('[role="combobox"][aria-label="Auto-unload when idle"]');
    assert.match(selector.textContent, /After 1 hour/);
    await act(async () => selector.click());
    await act(async () =>
      [...document.querySelectorAll('[role="option"]')].find((option) => option.textContent === 'Never').click()
    );
    assert.deepEqual(calls[2], ['setLocalProviderIdleTtl', [0]]);
    await act(async () => selector.click());
    await act(async () =>
      [...document.querySelectorAll('[role="option"]')]
        .find((option) => option.textContent === 'After 30 minutes')
        .click()
    );
    assert.deepEqual(calls[3], ['setLocalProviderIdleTtl', [1800]]);
  } finally {
    await mounted.dispose();
  }
});

test('installed model lists its facts and deletion waits for an exact-path confirmation', async () => {
  const current = status({
    installed: true,
    runtime: { installed: true },
    running: false,
    models: [
      {
        id: 'installed',
        name: 'Managed model',
        installed: true,
        sizeBytes: 1e9,
        supportsFunctionCalling: true,
        loadTimeMs: 1200,
        inference: { firstResponseMs: 250, tokensPerSecond: 24.5 },
      },
    ],
  });
  const calls = [];
  const mounted = await mount(
    {
      readCapabilities: async () => [{ ok: true, value: { localProvider: current } }],
    },
    current,
    async (capability, args) => {
      calls.push([capability, args]);
      if (capability === 'getLocalProviderModelDetails')
        return { confirmationToken: 'confirmed-file', files: [{ path: 'C:\\Managed\\installed.gguf', size: 1e9 }] };
      return { localProvider: current };
    }
  );
  try {
    const detail = () => document.querySelector('[data-feature-id="localProvider"]');
    // Repair and verification are chat-driven (local-provider skill): the
    // row carries its facts and one Delete control, no maintenance clutter.
    assert.match(detail().textContent, /Managed model/);
    assert.match(detail().textContent, /1.0 GB/);
    assert.equal(actionButton('Verify integrity'), null);
    await act(async () => actionButton('Delete').click());
    assert.equal(calls.filter(([name]) => name === 'deleteLocalProviderModel').length, 0);
    const confirmation = document.querySelector('[role="alertdialog"]');
    assert.match(confirmation.textContent, /C:\\Managed\\installed.gguf/);
    assert.match(confirmation.textContent, /Permanently deletes/);
    await act(async () => confirmation.querySelector('button.is-danger').click());
    assert.deepEqual(calls.at(-1), ['deleteLocalProviderModel', ['confirmed-file']]);
  } finally {
    await mounted.dispose();
  }
});

test('a loaded model can be deleted while idle but not while it answers a request', async () => {
  const model = { id: 'installed', name: 'Managed model', installed: true, sizeBytes: 1e9 };
  const loaded = (requests) =>
    status({
      installed: true,
      runtime: { installed: true },
      running: true,
      activeModel: 'installed',
      activeRequests: requests,
      models: [model],
    });
  let current = loaded(0);
  const mounted = await mount(
    { readCapabilities: async () => [{ ok: true, value: { localProvider: current } }] },
    current,
    async () => ({ confirmationToken: 'token', files: [{ path: 'C:\\Managed\\installed.gguf', size: 1e9 }] })
  );
  try {
    const remove = () => actionButton('Delete');
    assert.equal(remove().disabled, false);
    await act(async () => remove().click());
    assert.match(document.querySelector('[role="alertdialog"]').textContent, /unloaded first/);
    current = loaded(1);
    await mounted.render(current);
    assert.equal(remove().disabled, true);
  } finally {
    await mounted.dispose();
  }
});

test('a damaged existing model is flagged for chat repair without showing uninstalled search candidates', async () => {
  const current = status({
    installed: true,
    runtime: { installed: true },
    models: [
      { id: 'damaged', name: 'Damaged model', installed: false, present: true },
      { id: 'candidate', name: 'Uninstalled candidate', installed: false, present: false },
    ],
  });
  const mounted = await mount(
    {
      readCapabilities: async () => [{ ok: true, value: { localProvider: current } }],
    },
    current,
    async () => ({})
  );
  try {
    const detail = document.querySelector('[data-feature-id="localProvider"]');
    assert.match(detail.textContent, /Damaged model/);
    assert.match(detail.textContent, /Needs repair/);
    assert.doesNotMatch(detail.textContent, /Uninstalled candidate/);
    assert.equal(
      [...detail.querySelectorAll('button')].find((button) => button.textContent === 'Repair'),
      undefined
    );
  } finally {
    await mounted.dispose();
  }
});
