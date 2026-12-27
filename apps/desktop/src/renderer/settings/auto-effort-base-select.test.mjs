import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'PointerEvent', 'Event', 'KeyboardEvent'],
  actEnvironment: false,
});
globalThis.getComputedStyle = dom.window.getComputedStyle.bind(dom.window);
globalThis.React = React;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { userAgent: 'Windows' } });
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };

const { createRoot } = await import('react-dom/client');
const { BuiltInFeaturesPanel } = await import('./built-in-features-panel.tsx');
const { t: translate } = await import('../i18n.ts');

const api = { invokeCapability: async () => ({ value: {} }) };

function mountRoot(t) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return root;
}

const builtIn = {
  kind: 'local',
  source: 'model',
  route: null,
  address: 'https://api.typesafe.ai',
  model: 'jev-latest',
  keySaved: false,
  failed: false,
};

/** The open detail over a host that keeps the judge choice, and the calls it was sent. */
async function openJudge(
  t,
  judge,
  autoEffort = { installed: true, enabled: true, supported: true },
  answer = () => undefined
) {
  const calls = [];
  const root = mountRoot(t);
  const render = (autoEffortJudge) =>
    act(async () =>
      root.render(
        React.createElement(BuiltInFeaturesPanel, {
          api,
          data: { toolModules: { autoEffort, autoEffortBase: 'high', autoEffortJudge } },
          snapshot: {},
          pending: '',
          run: async (name, args) => {
            calls.push([name, args]);
            answer();
            return {};
          },
        })
      )
    );
  await render(judge);
  await act(async () => document.querySelector('[data-built-in-feature="autoEffort"]').click());
  return { calls, render };
}

const rows = () => [...document.querySelectorAll('[data-extension-item]')].map((row) => row.dataset.extensionItem);
const labelled = (tag, label) => document.querySelector(`${tag}[aria-label="${translate(label)}"]`);
const button = (label) =>
  [...document.querySelectorAll('.auto-effort-judge-field button')].find(
    (node) => node.textContent === translate(label)
  );

async function type(input, value) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, 'value').set.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

test('an API judge edits its address, model and key, and a saved key is never shown', async (t) => {
  const judge = { ...builtIn, kind: 'external', source: 'api' };
  const { calls, render } = await openJudge(t, judge);
  assert.deepEqual(
    rows().slice(2),
    ['Connection method', 'Address', 'Model', 'API key'].map((label) => translate(label))
  );
  const facts = document.querySelectorAll('.extensions-dialog-facts dt');
  assert.deepEqual(
    [...facts].map((node) => node.textContent),
    [translate('Supported models')]
  );

  const address = labelled('input', 'Address');
  await act(async () => address.focus());
  await type(address, ' https://judge.test ');
  await act(async () => address.blur());
  const key = labelled('input', 'API key');
  assert.equal(key.type, 'password');
  assert.equal(button('Save').disabled, true);
  await type(key, 'sk-1');
  await act(async () => button('Save').click());
  assert.deepEqual(calls, [
    ['setAutoEffortJudge', [{ address: 'https://judge.test' }]],
    ['setAutoEffortJudge', [{ address: builtIn.address }, 'sk-1']],
  ]);

  await render({ ...judge, keySaved: true });
  assert.equal(labelled('input', 'Saved API key').disabled, true);
  await act(async () => button('Replace').click());
  assert.equal(document.activeElement, labelled('input', 'API key'));
  await act(async () => labelled('input', 'API key').blur());
  assert.ok(labelled('input', 'Saved API key'), 'an empty field left goes back to the saved key');
});
