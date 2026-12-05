import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { installTestDom } from './test-support/test-dom.mjs';
import { SidebarUsage } from './SidebarUsage.tsx';
import { ModelCatalog } from './model-catalog.tsx';
import { PeakBadge } from './PeakBadge.tsx';
import { publishUsageDashboard, getUsageDashboardSnapshot } from './usage-dashboard-store.ts';
import { quotaResetLabel } from './quota-continue.ts';
import { t as translate } from './i18n.ts';

const activePeak = {
  eligible: true,
  active: true,
  endsAt: 1796511600000,
  nextStartAt: 1796526000000,
};
const inactivePeak = {
  eligible: true,
  active: false,
  endsAt: null,
  nextStartAt: 1796511600000,
};
const peakModel = {
  provider: 'stepfun',
  model: 'step-5',
  display: 'Step 5',
  effortOptions: [],
  fastCapable: false,
  fastPreferred: false,
  peak: activePeak,
};
const alternateModel = {
  provider: 'openai',
  model: 'gpt-5',
  display: 'GPT-5',
  effortOptions: [{ value: 'high', label: 'High' }],
  fastCapable: false,
  fastPreferred: false,
};
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

function mount(t) {
  const dom = installTestDom(t, {
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    rootId: 'root',
    expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'Event'],
  });
  dom.window.HTMLElement.prototype.scrollIntoView = () => undefined;
  return dom;
}

test('the usage sanitizer and flyout preserve and show the exact active peak row', async (t) => {
  const { root, document } = mount(t);
  const dashboard = {
    rows: [{ id: 'stepfun', authenticated: true, peak: activePeak }],
  };
  assert.equal(publishUsageDashboard(dashboard), true);
  assert.deepEqual(getUsageDashboardSnapshot().dashboard.rows[0].peak, activePeak);
  await act(async () => root.render(React.createElement(SidebarUsage, { api: {} })));
  const badge = document.querySelector('[data-usage-provider="stepfun"] .sidebar-usage-peak-badge');
  assert.equal(
    badge.textContent,
    translate('Peak 2x active until {{time}}', { time: quotaResetLabel(activePeak.endsAt) })
  );
});

test('a mounted badge rerenders at endsAt without another event', async (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: activePeak.endsAt - 1_000 });
  const { root, document } = mount(t);
  await act(async () => root.render(React.createElement(PeakBadge, { status: activePeak })));
  assert.ok(document.querySelector('.model-peak-badge').textContent.includes('Peak 2x active until'), 'active before endsAt');
  await act(async () => t.mock.timers.tick(1_000));
  assert.equal(document.querySelector('.model-peak-badge').textContent, translate('Peak 2x'));
});

test('an expired active model status renders as not active', async (t) => {
  t.mock.method(Date, 'now', () => activePeak.endsAt + 1);
  const { root, document } = mount(t);
  await act(async () =>
    root.render(
      React.createElement(ModelCatalog, {
        models: [peakModel],
        provider: 'stepfun',
        model: 'step-5',
        onSelect() {},
        onClose() {},
      })
    )
  );
  assert.equal(document.querySelector('.model-peak-badge').textContent, translate('Peak 2x'));
});

test('the flyout hides inactive and expired active badges', async (t) => {
  t.mock.method(Date, 'now', () => activePeak.endsAt + 1);
  const { root, document } = mount(t);
  const render = (peak) => act(async () => {
    publishUsageDashboard({ rows: [{ id: 'stepfun', authenticated: true, ...(peak ? { peak } : {}) }] });
    await root.render(React.createElement(SidebarUsage, { api: {} }));
  });
  await render(inactivePeak);
  assert.equal(document.querySelector('.sidebar-usage-peak-badge'), null);
  await render(activePeak);
  assert.equal(document.querySelector('.sidebar-usage-peak-badge'), null);
});

test('a usage row without peak shows no peak badge', async (t) => {
  const { root, document } = mount(t);
  publishUsageDashboard({ rows: [{ id: 'stepfun', authenticated: true }] });
  await act(async () => root.render(React.createElement(SidebarUsage, { api: {} })));
  assert.equal(document.querySelector('.sidebar-usage-peak-badge'), null);
});

test('the model picker distinguishes eligible, active, and missing peak rows', async (t) => {
  const { root, document } = mount(t);
  const render = (models) =>
    act(async () =>
      root.render(
        React.createElement(ModelCatalog, {
          models,
          provider: 'openai',
          model: 'gpt-5',
          onSelect() {},
          onClose() {},
        })
      )
    );
  await render([peakModel, { ...peakModel, model: 'step-5-preview', peak: inactivePeak }, alternateModel]);
  const badges = [...document.querySelectorAll('.model-peak-badge')];
  assert.deepEqual(badges.map((badge) => badge.textContent), [
    translate('Peak 2x active until {{time}}', { time: quotaResetLabel(activePeak.endsAt) }),
    translate('Peak 2x'),
  ]);
  await render([alternateModel]);
  assert.equal(document.querySelector('.model-peak-badge'), null);
});

