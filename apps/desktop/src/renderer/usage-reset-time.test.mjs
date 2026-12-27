import assert from 'node:assert/strict';
import test from 'node:test';

import { nextUsageResetVerificationAt, usageResetPresentation } from './usage-reset-time.ts';

test('expired usage shows 0% until verification, then dashes when still unknown', () => {
  assert.deepEqual(
    usageResetPresentation({
      percent: 100,
      resetAt: 1_000,
      refreshedAt: 900,
      verificationFailed: false,
      now: 1_001,
    }),
    { percent: 0, resetTextOverride: '—' }
  );
  assert.deepEqual(
    usageResetPresentation({
      percent: 100,
      resetAt: 1_000,
      refreshedAt: 900,
      verificationFailed: true,
      now: 1_001,
    }),
    { percent: null, resetTextOverride: '—' }
  );
  assert.deepEqual(
    usageResetPresentation({
      percent: 100,
      resetAt: 1_000,
      refreshedAt: 1_001,
      verificationFailed: false,
      now: 1_001,
    }),
    { percent: null, resetTextOverride: '—' }
  );
  assert.deepEqual(
    usageResetPresentation({
      percent: 100,
      resetAt: 1_000,
      refreshedAt: 1_001,
      verificationFailed: false,
      verifying: true,
      now: 1_001,
    }),
    { percent: 0, resetTextOverride: '—' }
  );
  assert.deepEqual(
    usageResetPresentation({
      percent: 97,
      resetAt: 1_000,
      refreshedAt: 900,
      verificationFailed: false,
      now: 999,
    }),
    { percent: 97, resetTextOverride: null }
  );
});

test('reset verification selects the earliest strictly future reset timestamp', () => {
  assert.equal(nextUsageResetVerificationAt([3_000, 1_000, 2_000], 900), 1_000);
  assert.equal(nextUsageResetVerificationAt([3_000, 1_000, 2_000], 1_500), 2_000);
  assert.equal(nextUsageResetVerificationAt([3_000, 2_000], 2_000), 3_000);
  assert.equal(nextUsageResetVerificationAt([1_000, 2_000], 2_000), null);
});
