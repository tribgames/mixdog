import assert from 'node:assert/strict';
import test from 'node:test';
import { failed, keysFor, latestQuotaFailure, quota } from './quota-continue-fixtures.mjs';

test('quota failure: only the latest failed turndone with quota and no later turn', () => {
  const base = [{ kind: 'user', id: 'u1', text: 'hi' }];
  assert.deepEqual(latestQuotaFailure([...base, failed()], keysFor([...base, failed()])), {
    turnKey: 'turn:u1',
    kind: 'quota_exhausted',
    quota,
  });
  for (const kind of ['overloaded', 'rate_limited', 'auth', 'policy', 'context_overflow']) {
    const other = [...base, failed({ errorKind: { kind } })];
    assert.equal(latestQuotaFailure(other, keysFor(other)), null, `${kind} has no usage banner`);
  }
  const plan = [...base, failed({ errorKind: { kind: 'entitlement' } })];
  assert.equal(latestQuotaFailure(plan, keysFor(plan))?.kind, 'entitlement');
  const described = [...base, failed({ quota: { ...quota }, errorKind: { kind: 'quota_exhausted', resetAt: 5_000 } })];
  assert.equal(latestQuotaFailure(described, keysFor(described))?.quota.resetAt, 5_000, 'reset from the descriptor');
  const noQuota = [...base, { kind: 'turndone', status: 'failed' }];
  assert.equal(latestQuotaFailure(noQuota, keysFor(noQuota)), null);
  const done = [...base, failed({ status: 'done' })];
  assert.equal(latestQuotaFailure(done, keysFor(done)), null);
  const later = [...base, failed(), { kind: 'user', id: 'u2', text: 'again' }];
  assert.equal(latestQuotaFailure(later, keysFor(later)), null, 'a later turn hides it');
  assert.equal(latestQuotaFailure([], []), null);
});
