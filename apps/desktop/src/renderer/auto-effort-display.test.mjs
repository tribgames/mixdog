import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Event', 'CustomEvent'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };

const { ModelRouteLabel } = await import('./provider-display.tsx');
const {
  convertLegacyAutoEffort,
  effortAutoField,
  effortAutoKey,
  mergeEffortAuto,
  needsLegacyAutoEffortConversion,
  pickEffortAuto,
  publishAutoEffort,
  readEffortAuto,
  resolveEffortAuto,
  routeAutoEffortActive,
} = await import('./auto-effort-store.ts');
const { convertDraftPanePrefs, convertLegacyModelSelection } = await import('./draft-pane-prefs-store.ts');

const setSwitch = (enabled, installed = true) =>
  act(async () => publishAutoEffort({ autoEffort: { installed, enabled, supported: true } }));

test('explicit effortAuto helpers and single legacy conversion never mistake legacy true for Auto when switch is off', () => {
  assert.equal(readEffortAuto(undefined), undefined);
  assert.equal(readEffortAuto(null), undefined);
  assert.equal(readEffortAuto(true), true);
  assert.equal(readEffortAuto(false), false);
  assert.equal(pickEffortAuto(undefined, null), undefined);
  assert.equal(pickEffortAuto(undefined, true, false), true);
  assert.equal(pickEffortAuto(false, true), false);
  assert.deepEqual(effortAutoField(undefined, true), {});
  assert.deepEqual(effortAutoField(true, true), { effortAuto: true });
  assert.deepEqual(effortAutoField(false, true), { effortAuto: false });
  assert.deepEqual(effortAutoField(true, false), {});
  assert.equal(mergeEffortAuto(true, undefined), true);
  assert.equal(mergeEffortAuto(undefined, false), false);
  assert.equal(mergeEffortAuto(true, false), false);
  assert.equal(mergeEffortAuto(undefined, undefined), undefined);
  assert.deepEqual([effortAutoKey(true), effortAutoKey(false), effortAutoKey(undefined)], ['1', '0', '']);

  // One-time legacy conversion: only `autoEffort: true` with switch on becomes Auto; absent or `false` stays Manual.
  assert.equal(convertLegacyAutoEffort(true, true), true);
  assert.equal(convertLegacyAutoEffort(true, false), false);
  assert.equal(convertLegacyAutoEffort(undefined, true), false);
  assert.equal(convertLegacyAutoEffort(undefined, false), false);
  assert.equal(convertLegacyAutoEffort(null, true), false);
  assert.equal(convertLegacyAutoEffort(false, true), false);
  assert.equal(resolveEffortAuto({ effortAuto: true, autoEffort: false }, false), true);
  assert.equal(resolveEffortAuto({ effortAuto: false, autoEffort: true }, true), false);
  assert.equal(resolveEffortAuto({ autoEffort: true }, false), false);
  assert.equal(resolveEffortAuto({ autoEffort: true }, true), true);
  assert.equal(resolveEffortAuto({}, true), false);
  assert.equal(resolveEffortAuto({}, false), false);

  // Master switch gates Auto: explicit effortAuto === true + switch on + installed judge activates Auto.
  assert.equal(routeAutoEffortActive(undefined, { installed: false, enabled: true, supported: true }), false);
  assert.equal(routeAutoEffortActive(undefined, { installed: true, enabled: false, supported: true }), false);
  assert.equal(routeAutoEffortActive(undefined, { installed: true, enabled: true, supported: true }), false);
  assert.equal(routeAutoEffortActive(true, { installed: false, enabled: true, supported: true }), false);
  assert.equal(routeAutoEffortActive(true, { installed: true, enabled: false, supported: true }), false);
  assert.equal(routeAutoEffortActive(true, { installed: true, enabled: true, supported: true }), true);
  assert.equal(routeAutoEffortActive(false, { installed: true, enabled: true, supported: true }), false);
});

test('update regression: legacy localStorage prefs with autoEffort: true convert across switch-on, switch-off, and uninstalled judge', async (t) => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const labelFor = async (selection) => {
    await act(async () =>
      root.render(
        React.createElement(ModelRouteLabel, {
          model: 'Opus',
          effort: selection.effort,
          effortAuto: selection.effortAuto,
          autoEffortCapable: true,
        })
      )
    );
    return host.textContent;
  };
  const legacyPrefs = {
    projectPath: '/work',
    modelSelection: { provider: 'anthropic', model: 'opus', effort: 'high', autoEffort: true },
    workflow: null,
  };
  assert.equal(needsLegacyAutoEffortConversion(legacyPrefs.modelSelection), true);

  // 1. Switch ON + judge installed -> Auto
  await setSwitch(true, true);
  const convertedOn = convertDraftPanePrefs(legacyPrefs, true);
  assert.equal(convertedOn.modelSelection.effortAuto, true);
  assert.equal(Object.hasOwn(convertedOn.modelSelection, 'autoEffort'), false);
  assert.equal(needsLegacyAutoEffortConversion(convertedOn.modelSelection), false);
  assert.equal(await labelFor(convertedOn.modelSelection), 'Opus Auto');
  const unflaggedOn = convertLegacyModelSelection({ provider: 'anthropic', model: 'opus', effort: 'high' }, true);
  assert.equal(unflaggedOn.effortAuto, false);
  assert.equal(await labelFor(unflaggedOn), 'Opus High');

  // 2. Switch OFF + judge installed -> Manual (legacy autoEffort: true is NOT Auto!)
  await setSwitch(false, true);
  const convertedOff = convertDraftPanePrefs(legacyPrefs, false);
  assert.equal(convertedOff.modelSelection.effortAuto, false);
  assert.equal(Object.hasOwn(convertedOff.modelSelection, 'autoEffort'), false);
  assert.equal(await labelFor(convertedOff.modelSelection), 'Opus High');

  // 3. Judge NOT installed + switch ON -> displays saved level, never Auto
  await setSwitch(true, false);
  const convertedNoJudge = convertLegacyModelSelection(legacyPrefs.modelSelection, true);
  assert.equal(convertedNoJudge.effortAuto, true);
  assert.equal(await labelFor(convertedNoJudge), 'Opus High');
});
