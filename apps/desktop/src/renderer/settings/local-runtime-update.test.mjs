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
const push = (localProvider) =>
  act(async () =>
    pushSections({
      kind: 'sections',
      changes: [
        {
          section: 'toolModules',
          key: null,
          entry: { section: 'toolModules', key: null, revision: ++sectionRevision, value: { localProvider } },
        },
      ],
    })
  );

const { createRoot } = await import('react-dom/client');
const { BuiltInFeaturesPanel } = await import('./built-in-features-panel.tsx');

function status({ runtime = {}, update = {}, ...overrides } = {}) {
  return {
    available: true,
    installed: true,
    enabled: true,
    hardware: { gpu: { name: 'RTX 4090' } },
    models: [],
    runtime: {
      installed: true,
      version: 'b10621',
      pinnedVersion: 'b10621',
      downloadBytes: 6e8,
      canRevert: false,
      ...runtime,
      update: { state: 'idle', available: false, latestVersion: null, lastError: null, ...update },
    },
    ...overrides,
  };
}

async function mount(initial, run) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await push(initial);
  await act(async () =>
    root.render(
      React.createElement(BuiltInFeaturesPanel, {
        api: { invokeCapability: async () => ({ value: { localProvider: initial } }) },
        data: { toolModules: {} },
        snapshot: {},
        pending: '',
        run,
      })
    )
  );
  await act(async () => document.querySelector('[data-built-in-feature="localProvider"]').click());
  return async () => {
    await act(async () => root.unmount());
    await act(async () => {
      pushSections({ kind: 'replace', stage: 'begin' });
      pushSections({ kind: 'replace', stage: 'commit' });
    });
    host.remove();
  };
}

const runtimeLine = () =>
  [...document.querySelectorAll('[data-feature-id="localProvider"] dt')].find((dt) => dt.textContent === 'Runtime')
    ?.parentElement;
const button = (label) => [...runtimeLine().querySelectorAll('button')].find((each) => each.textContent === label);
const buttonLabels = () => [...runtimeLine().querySelectorAll('button')].map((each) => each.textContent);
const unused = () => assert.fail('no command expected');

test('update available: the line names the new build and Update installs it', async () => {
  const calls = [];
  const dispose = await mount(
    status({ update: { state: 'available', available: true, latestVersion: 'b10874' } }),
    async (capability, args) => {
      calls.push([capability, args]);
      return { job: {} };
    }
  );
  try {
    assert.match(runtimeLine().textContent, /b10874 is available\./);
    assert.deepEqual(buttonLabels(), ['Update']);
    await act(async () => button('Update').click());
    assert.deepEqual(calls, [['installLocalProviderRuntimeUpdate', []]]);
  } finally {
    await dispose();
  }
});

test('paused update: one paused line and Resume, which restarts the runtime slot', async () => {
  const calls = [];
  const dispose = await mount(
    status({
      update: { state: 'available', available: true, latestVersion: 'b10874' },
      installations: [{ phase: 'runtime', kind: 'user_update', state: 'paused', stage: 'paused', percent: 35 }],
    }),
    async (capability, args) => {
      calls.push([capability, args]);
      return { job: {} };
    }
  );
  try {
    assert.match(runtimeLine().textContent, /Paused · downloaded files are kept/);
    assert.doesNotMatch(runtimeLine().textContent, /is available/);
    assert.equal(runtimeLine().querySelector('[role="progressbar"]'), null);
    assert.deepEqual(buttonLabels(), ['Resume']);
    await act(async () => button('Resume').click());
    assert.deepEqual(calls, [['startLocalProviderInstallation', ['runtime']]]);
  } finally {
    await dispose();
  }
});

test('pin migration: a quiet line with no controls, and a banner only once it settles failed', async () => {
  const migration = { jobId: 'pin-job', phase: 'runtime', kind: 'pin_migration', state: 'running', percent: 40 };
  const dispose = await mount(
    status({ runtime: { version: 'b10500' }, update: { state: 'idle' }, installations: [migration] }),
    unused
  );
  try {
    assert.match(runtimeLine().textContent, /Switching to the tested build b10621…/);
    assert.doesNotMatch(runtimeLine().textContent, /Updating/);
    assert.deepEqual(buttonLabels(), []);
    assert.equal(runtimeLine().querySelector('[role="progressbar"]'), null);
    assert.equal(runtimeLine().querySelector('.error-notice'), null);
    await push(
      status({
        runtime: { version: 'b10500' },
        update: {
          state: 'failed',
          lastError: { code: 'download_failed', operation: 'pin_migration', detail: 'connection reset' },
        },
        installations: [{ ...migration, state: 'failed', error: 'connection reset' }],
      })
    );
    assert.equal(runtimeLine().querySelector('.error-notice .error-notice-copy').textContent, FAILURES.download_failed);
    assert.deepEqual(buttonLabels(), ['Check for update', 'Show details']);
  } finally {
    await dispose();
  }
});

const FAILURES = {
  no_asset_for_platform: 'This release has no runtime build for this PC.',
  hash_mismatch: "The downloaded runtime didn't match its published hash.",
  extract_failed: "The downloaded runtime couldn't be unpacked.",
  smoke_check_failed: 'The new runtime failed its test run, so the current one is kept.',
  download_failed: "The runtime couldn't be downloaded.",
  busy: 'Local models are busy. Try again when the current work finishes.',
  nothing_to_revert: 'There is no previous runtime to go back to.',
};

test('revert: offered when a previous runtime is kept, and the line confirms the switch back', async () => {
  const calls = [];
  const dispose = await mount(
    status({
      runtime: { version: 'b10874', canRevert: true, previousVersion: 'b10621' },
      update: { state: 'up_to_date' },
    }),
    async (capability, args) => {
      calls.push([capability, args]);
      return { revertedFrom: 'b10874', activeVersion: 'b10621', previousVersion: 'b10874' };
    }
  );
  try {
    assert.deepEqual(buttonLabels(), ['Check for update', 'Use previous version']);
    await act(async () => button('Use previous version').click());
    assert.deepEqual(calls, [['revertLocalProviderRuntime', []]]);
    assert.match(runtimeLine().textContent, /Switched back to b10621\./);
  } finally {
    await dispose();
  }
});
