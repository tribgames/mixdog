import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import i18next from 'i18next';
import { UsageStatsBody, resolveUsageTrendGrouping } from './UsageStatsSurface.tsx';
import { CommandSurface } from './CommandSurface.tsx';
import { holdStatsDataCache, refreshStatsDataCache } from './command-surface-cache.ts';
import { t } from './i18n.ts';
import {
  adoptSidebarReferenceHost,
  resetSidebarReferenceCache,
  updateSidebarReference,
} from './sidebar-reference-cache.ts';
import { usageMoney } from './usage-format.ts';
import { HOVER_POPOVER_CLOSE_DELAY_MS } from './hover-popover.ts';
import { usageSnapshot } from './test-support/usage-stats-fixture.mjs';
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  actEnvironment: false,
});
function harness(context, Component = UsageStatsBody) {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><main></main></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['HTMLElement', 'Node', 'history'],
    actEnvironment: false,
  });
  const root = createRoot(document.querySelector('main'));
  context.after(async () => {
    await act(async () => root.unmount());
    dom.window.close();
  });
  return async (props) => act(async () => root.render(React.createElement(Component, props)));
}
const snapshot = (view = 'hour', tokens = 1200, anchor, dates = {}) =>
  usageSnapshot(view, tokens, { anchor, ...dates });
function button(label) {
  return [...document.querySelectorAll('button')].find((node) => node.textContent === t(label));
}
const periodTrigger = () => document.querySelector(`.stats-controls [role="combobox"][aria-label="${t('Period')}"]`);
const periodShown = () => periodTrigger().querySelector('.mx-select-value').textContent;
const periodOptions = () => [
  ...(document.getElementById(periodTrigger().getAttribute('aria-controls'))?.querySelectorAll('[role="option"]') ||
    []),
];
/** The names under the trend's bars. */
const axisLabels = () => [...document.querySelectorAll('.stats-trend footer span')].map((node) => node.textContent);
/** Opens the period dropdown and picks `label` from its menu. */
async function pickPeriod(label) {
  await act(async () => periodTrigger().click());
  const option = periodOptions().find((node) => node.textContent === t(label));
  await act(async () => option.click());
}
/** The alert heads with the read that failed; the cause is behind Show details. */
async function assertLoadFailure(cause) {
  const alert = document.querySelector('[role="alert"]');
  assert.equal(alert.querySelector('.error-notice-copy').textContent, t("Couldn't load usage."));
  await act(async () => alert.querySelector('[aria-expanded]').click());
  assert.equal(alert.querySelector('.error-notice-details').textContent, cause);
}

export {
  CommandSurface,
  HOVER_POPOVER_CLOSE_DELAY_MS,
  adoptSidebarReferenceHost,
  assertLoadFailure,
  axisLabels,
  button,
  harness,
  holdStatsDataCache,
  i18next,
  periodOptions,
  periodShown,
  periodTrigger,
  pickPeriod,
  refreshStatsDataCache,
  resetSidebarReferenceCache,
  resolveUsageTrendGrouping,
  restore,
  snapshot,
  t,
  updateSidebarReference,
  usageMoney,
};
