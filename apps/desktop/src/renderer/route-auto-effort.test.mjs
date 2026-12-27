// Auto reasoning is a per-route flag (absent = on, only `false` is off). The
// route sheet writes the route it edits and never the Settings master switch.
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Node', 'HTMLElement', 'Event', 'KeyboardEvent', 'navigator'],
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
window.HTMLElement.prototype.scrollIntoView = () => {};
const capabilityCalls = [];
let master = { installed: true, enabled: true, supported: true };
window.mixdogDesktop = {
  routeAutoEffort: true,
  async invokeCapability(request) {
    capabilityCalls.push(request.capability);
    return { value: { autoEffort: master } };
  },
};
after(restore);

const { createRoot } = await import('react-dom/client');
const { ModelRouteEditor } = await import('./ModelRouteEditor.tsx');
const { publishAutoEffort } = await import('./auto-effort-store.ts');

const option = (autoEffortCapable, extra = {}) => ({
  provider: 'anthropic',
  model: 'opus',
  display: 'Opus',
  effortOptions: ['low', 'high'].map((value) => ({ value, label: value })),
  fastCapable: false,
  fastPreferred: false,
  ...(autoEffortCapable ? { autoEffortCapable: true } : {}),
  ...extra,
});

const setMaster = async (state) => {
  master = state;
  await act(async () => publishAutoEffort({ autoEffort: state }));
};
const noSwitch = () => document.querySelector('input[aria-label="Auto reasoning"]');
const autoItem = () => document.querySelector('[data-effort-option="auto"]');
const openEffort = async () => {
  if (document.querySelector('.route-sheet-option')) return;
  const row = [...document.querySelectorAll('.route-sheet-row[role="menuitem"]')].find((node) =>
    node.textContent.startsWith('Reasoning effort')
  );
  await act(async () => row.click());
};
const effortItems = () => [...document.querySelectorAll('.route-sheet-option')];
const checkedLabel = () => effortItems().find((node) => node.getAttribute('aria-checked') === 'true')?.textContent;

async function mount(t, props) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () => root.render(React.createElement(ModelRouteEditor, { composerParity: true, ...props })));
  await act(async () => document.querySelector('.mx-pick-room button').click());
  return host;
}

test('Auto is the first effort item, checked when effortAuto is true; picking a level writes effortAuto: false, not the master', async (t) => {
  await setMaster({ installed: true, enabled: true, supported: true });
  capabilityCalls.length = 0;
  const efforts = [];
  const value = { provider: 'anthropic', model: 'opus', effort: 'high', effortAuto: true };
  await mount(t, {
    models: [option(true)],
    value,
    onChange: (selection) => efforts.push(selection),
  });
  assert.equal(noSwitch(), null, 'no Auto reasoning switch row');
  assert.match(
    [...document.querySelectorAll('.route-sheet-row[role="menuitem"]')].find((node) =>
      node.textContent.startsWith('Reasoning effort')
    ).textContent,
    /Auto/,
    'the row shows Auto while on'
  );
  await openEffort();
  assert.equal(effortItems()[0], autoItem(), 'Auto is first');
  assert.equal(checkedLabel(), 'Auto', 'explicit effortAuto: true reads as on');
  assert.equal(
    effortItems()[2].getAttribute('aria-checked'),
    'false',
    'the saved level is not checked while Auto is on'
  );
  await act(async () => effortItems()[2].click());
  assert.equal(efforts.length, 1);
  assert.equal(efforts[0].effortAuto, false);
  assert.equal(efforts[0].effort, 'high', 'picking the saved level still turns Auto off');
  assert.ok(!capabilityCalls.includes('setBuiltinToolEnabled'), 'the master is never written');
});

test('effortAuto: false shows the saved level, and picking Auto writes effortAuto: true', async (t) => {
  await setMaster({ installed: true, enabled: true, supported: true });
  const selections = [];
  const value = { provider: 'anthropic', model: 'opus', effort: 'high', effortAuto: false };
  await mount(t, { models: [option(true)], value, onChange: (selection) => selections.push(selection) });
  await openEffort();
  assert.equal(checkedLabel(), 'high');
  assert.equal(autoItem().getAttribute('aria-checked'), 'false');
  await act(async () => autoItem().click());
  assert.equal(selections[0].effortAuto, true);
  assert.equal(selections[0].model, 'opus');
});

test('a host without per-route Auto hides the switch and never gets effortAuto or +noauto', async (t) => {
  window.mixdogDesktop.routeAutoEffort = false;
  t.after(() => {
    window.mixdogDesktop.routeAutoEffort = true;
  });
  await setMaster({ installed: true, enabled: true, supported: true });
  const selections = [];
  await mount(t, {
    models: [option(true), option(true, { model: 'plain', display: 'plain' })],
    value: { provider: 'anthropic', model: 'opus', effort: 'high' },
    onChange: (selection) => selections.push(selection),
  });
  await openEffort();
  assert.equal(autoItem(), null, 'no Auto item on an older host');
  const modelRow = [...document.querySelectorAll('.route-sheet-row[role="menuitem"]')].find((node) =>
    node.textContent.startsWith('Model')
  );
  await act(async () => modelRow.click());
  const row = [...document.querySelectorAll('.model-option-row')].find((node) => node.textContent.includes('plain'));
  await act(async () => row.click());
  assert.equal(selections.length, 1);
  assert.equal(selections[0].model, 'plain');
  assert.equal(Object.hasOwn(selections[0], 'effortAuto'), false, 'an ordinary pick sends no effortAuto');
});
