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
const select = () => document.querySelector(`button[aria-label="${translate('Auto reasoning base')}"]`);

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

async function openAutoEffort(t, run, autoEffort, base) {
  const root = mountRoot(t);
  const render = (autoEffortBase) =>
    act(async () =>
      root.render(
        React.createElement(BuiltInFeaturesPanel, {
          api,
          data: { toolModules: { autoEffort, ...(autoEffortBase ? { autoEffortBase } : {}) } },
          snapshot: {},
          pending: '',
          run,
        })
      )
    );
  await render(base);
  await act(async () => document.querySelector('[data-built-in-feature="autoEffort"]').click());
  return render;
}

test('the Auto reasoning detail reads the base (default High) and saves a pick through setAutoEffortBase', async (t) => {
  const calls = [];
  const run = async (name, args) => {
    calls.push([name, args]);
    return {};
  };
  const render = await openAutoEffort(t, run, { installed: true, enabled: true, supported: true });
  assert.equal(select().textContent, translate('High'));
  await render('medium');
  assert.equal(select().textContent, translate('Medium'));
  await act(async () => select().click());
  const items = [...document.querySelectorAll('[role="option"]')];
  assert.deepEqual(
    items.map((node) => node.textContent),
    ['Low', 'Medium', 'High'].map((label) => translate(label))
  );
  await act(async () => items[0].click());
  assert.deepEqual(
    calls.filter(([name]) => name === 'setAutoEffortBase'),
    [['setAutoEffortBase', ['low']]]
  );
});

test('the Auto reasoning base is offered only once the feature is installed on a supported host', async (t) => {
  await openAutoEffort(t, async () => ({}), { installed: false, enabled: false, supported: true });
  assert.ok(document.querySelector('[data-feature-id="autoEffort"]'));
  assert.equal(select(), null);
});

test('an installed Auto reasoning on an unsupported host offers no base', async (t) => {
  await openAutoEffort(t, async () => ({}), { installed: true, enabled: false, supported: false });
  assert.ok(document.querySelector('[data-feature-id="autoEffort"]'));
  assert.equal(select(), null);
});
