import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { installTestDom } from './test-support/test-dom.mjs';
import { quotaResetLabel } from './quota-continue.ts';
import { t as translate } from './i18n.ts';

const resetAt = 1796511600000;
const mount = (t) => {
  const dom = installTestDom(t, {
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    rootId: 'root',
    expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'Event', 'MutationObserver'],
  });
  dom.window.requestAnimationFrame = globalThis.requestAnimationFrame;
  dom.window.cancelAnimationFrame = globalThis.cancelAnimationFrame;
  return dom;
};

test('peak pause card copy replaces the ordinary usage-limit title and keeps cancel available', async (t) => {
  const { ComposerQuotaCard } = await import('./ComposerQuotaCard.tsx');
  const { root, document } = mount(t);
  let cancelled = 0;
  const card = {
    kind: 'quota_exhausted',
    peakReason: 'stepfun_peak_paused',
    resetAt,
    otherAccount: false,
    reserved: true,
    busy: false,
    onToggleResume: () => cancelled += 1,
  };
  await act(async () => root.render(React.createElement(ComposerQuotaCard, { card })));
  assert.equal(
    document.querySelector('.composer-quota-card-title').textContent,
    translate('Paused for peak hours — resumes at {{time}}', { time: quotaResetLabel(resetAt) })
  );
  await act(async () => document.querySelector('.composer-quota-card-resume').click());
  assert.equal(cancelled, 1);
  await act(async () => root.render(React.createElement(ComposerQuotaCard, { card: { ...card, peakReason: undefined } })));
  assert.equal(document.querySelector('.composer-quota-card-title').textContent, translate('Usage limit reached'));
});

test('the peak resume island uses peak pause copy in its pill and panel', async (t) => {
  const { ComposerIsland } = await import('./ComposerIsland.tsx');
  const { root, document } = mount(t);
  await act(async () =>
    root.render(
      React.createElement(ComposerIsland, {
        sessionId: 's1',
        quotaResume: { model: 'Step 5', resetAt, peakReason: 'stepfun_peak_paused', onCancel() {} },
      })
    )
  );
  const expected = translate('Paused for peak hours — resumes at {{time}}', { time: quotaResetLabel(resetAt) });
  const pill = document.querySelector('.composer-island-seg-resume');
  assert.equal(pill.textContent.includes(expected), true);
  await act(async () => pill.click());
  assert.equal(document.querySelector('.composer-island-ptitle').textContent, expected);
});
