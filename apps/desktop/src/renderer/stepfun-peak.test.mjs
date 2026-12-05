import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';

import { normalizedProviderModels } from '../shared/desktop-transcript-limits.ts';
import {
  currentStepFunPeakStatus,
  normalizedStepFunPeakPolicy,
  normalizedStepFunPeakStatus,
} from '../shared/stepfun-peak.ts';
import { localizeRouteFallbackNotice } from './error-notice-copy.ts';
import { latestQuotaFailure } from './quota-continue.ts';
import { readCachedModelCatalog, writeCachedModelCatalog } from './model-catalog-cache.ts';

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

const storage = new Map();
globalThis.window = {
  localStorage: {
    getItem: (key) => storage.get(key) ?? null,
    setItem: (key, value) => storage.set(key, String(value)),
  },
};

test('peak active status expires at the core-provided end time', () => {
  assert.equal(currentStepFunPeakStatus(activePeak, activePeak.endsAt - 1).active, true);
  assert.deepEqual(currentStepFunPeakStatus(activePeak, activePeak.endsAt), {
    ...activePeak,
    active: false,
    endsAt: null,
  });
});

test('the Korean peak badge uses the final Writer text', () => {
  const catalog = JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'));
  assert.ok(catalog['Peak 2x'] === '피크 2x', `Writer text must be verbatim, got ${catalog['Peak 2x']}`);
});

test('model rows preserve the exact active peak status emitted by the core', () => {
  const [row] = normalizedProviderModels([
    { provider: 'stepfun', id: 'step-5', peak: activePeak },
  ]);
  assert.deepEqual(row.peak, activePeak);
});

test('a model without peak and an ineligible peak never become a peak badge source', () => {
  const rows = normalizedProviderModels([
    { provider: 'stepfun', id: 'step-5' },
    { provider: 'stepfun', id: 'step-5-preview', peak: { ...inactivePeak, eligible: false } },
    { provider: 'openai', id: 'gpt-5' },
  ]);
  assert.equal(rows[0].peak, undefined);
  assert.equal(rows[1].peak.eligible, false);
  assert.equal(rows[2].peak, undefined);
});

test('invalid nested peak data is refused rather than repaired into schedule state', () => {
  for (const peak of [
    { ...activePeak, active: true, endsAt: null },
    { ...activePeak, endsAt: '1796511600000' },
    { ...activePeak, nextStartAt: null },
  ]) {
    assert.equal(normalizedStepFunPeakStatus(peak), null);
    assert.equal(normalizedProviderModels([{ provider: 'stepfun', id: 'step-5', peak }])[0].peak, undefined);
  }
});

test('cached active peak status is not reused as a current schedule verdict', () => {
  storage.clear();
  writeCachedModelCatalog([
    { provider: 'stepfun', model: 'step-5', display: 'Step 5', peak: activePeak, effortOptions: [], fastCapable: false, fastPreferred: false },
  ]);
  const [row] = readCachedModelCatalog().models;
  assert.equal(row.peak.eligible, true);
  assert.equal(row.peak.active, false);
  assert.equal(row.peak.endsAt, null);
});

test('the canonical switch policy and a missing policy normalize to their contract shapes', () => {
  const policy = {
    mode: 'switch',
    alternate: { provider: 'openai', model: 'gpt-5', effort: 'high' },
  };
  assert.deepEqual(normalizedStepFunPeakPolicy(policy), policy);
  assert.equal(normalizedStepFunPeakPolicy(undefined), null);
});

test('invalid peak policies are refused at the renderer boundary', () => {
  for (const policy of [
    { mode: 'off', alternate: { provider: 'openai', model: 'gpt-5' } },
    { mode: 'switch' },
    { mode: 'switch', alternate: { provider: 'stepfun', model: 'step-5' } },
    { mode: 'switch', alternate: { provider: 'openai', model: 'gpt-5', effort: '' } },
    { mode: 'other' },
  ]) assert.equal(normalizedStepFunPeakPolicy(policy), null);
});

test('a peak switch notice uses the final Writer-owned reason phrase', () => {
  assert.equal(
    localizeRouteFallbackNotice('StepFun/step-5 peak 2x hours — switched to OpenAI/gpt-5.'),
    'StepFun/step-5 peak 2x hours — switched to OpenAI/gpt-5.'
  );
});

test('an ordinary switch keeps its existing notice and is not treated as peak', () => {
  assert.equal(
    localizeRouteFallbackNotice('StepFun/step-5 rate-limited — switched to OpenAI/gpt-5.'),
    'StepFun/step-5 rate-limited — switched to OpenAI/gpt-5.'
  );
  assert.equal(
    localizeRouteFallbackNotice('StepFun/step-5 StepFun peak pricing (2x) — switched to OpenAI/gpt-5.'),
    null
  );
});

test('the exact peak pause failure carries its reason and window end', () => {
  const item = {
    kind: 'turndone',
    status: 'failed',
    quota: { provider: 'stepfun', model: 'step-5', resetAt: 1796511600000 },
    errorKind: {
      kind: 'quota_exhausted',
      code: '',
      status: 0,
      retryAfterMs: null,
      resetAt: 1796511600000,
      providerName: 'StepFun',
      peakReason: 'stepfun_peak_paused',
    },
  };
  assert.deepEqual(latestQuotaFailure([item], ['turn-1']), {
    turnKey: 'turn-1',
    kind: 'quota_exhausted',
    peakReason: 'stepfun_peak_paused',
    quota: { provider: 'stepfun', model: 'step-5', resetAt: 1796511600000 },
  });
});

test('an ordinary quota failure never acquires the peak pause reason', () => {
  const item = {
    kind: 'turndone',
    status: 'failed',
    quota: { provider: 'stepfun', model: 'step-5', resetAt: 1796511600000 },
    errorKind: {
      kind: 'quota_exhausted',
      resetAt: 1796511600000,
    },
  };
  const failure = latestQuotaFailure([item], ['turn-1']);
  assert.equal(failure.kind, 'quota_exhausted');
  assert.equal(failure.peakReason, undefined);
});
