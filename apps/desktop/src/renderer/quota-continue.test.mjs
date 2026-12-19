import assert from 'node:assert/strict';
import test from 'node:test';
import {
  failed,
  keysFor,
  latestQuotaFailure,
  quota,
  quotaDismissKey,
  quotaPanelVisible,
  quotaRemainingLabel,
  quotaResetLabel,
  rosterOffersOtherAccount,
  translate,
} from './quota-continue-fixtures.mjs';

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

test('a stop the user’s own setting made carries what it was: the usage cap or a pin to a gone account', () => {
  const base = [{ kind: 'user', id: 'u1', text: 'hi' }];
  const held = (hold) => {
    const items = [...base, failed({ quota: { ...quota, hold } })];
    return latestQuotaFailure(items, keysFor(items))?.quota.hold;
  };
  assert.deepEqual(held({ kind: 'cap', percent: 80 }), { kind: 'cap', percent: 80 });
  assert.deepEqual(held({ kind: 'pinMissing' }), { kind: 'pinMissing' });
  assert.deepEqual(held({ kind: 'pinnedLimit' }), { kind: 'pinnedLimit' });
  assert.equal(held(undefined), undefined, "the provider's own limit holds nothing of the user's");
  assert.equal(held({ kind: 'cap' }), undefined, 'a cap without its value is not read as one');
});

test('panel visibility: idle, undismissed, quota present', () => {
  const failure = { turnKey: 'turn:u1', kind: 'quota_exhausted', quota };
  const state = { failure, sessionId: 's1', busy: false, dismissedKey: '' };
  assert.equal(quotaPanelVisible(state), true, 'exhausted quota stays visible without a known reset');
  const known = { ...failure, quota: { ...quota, resetAt: 5_000 } };
  assert.equal(quotaPanelVisible({ ...state, failure: known }), true);
  assert.equal(quotaPanelVisible({ ...state, failure: { ...failure, kind: 'billing' } }), true);
  assert.equal(quotaPanelVisible({ ...state, failure: null }), false, 'no quota failure / a later turn');
  const live = { ...state, failure: known };
  assert.equal(quotaPanelVisible({ ...live, busy: true }), false);
  assert.equal(quotaPanelVisible({ ...live, dismissedKey: quotaDismissKey('s1', 'turn:u1') }), false);
  assert.equal(quotaPanelVisible({ ...live, dismissedKey: quotaDismissKey('s1', 'turn:u0') }), true);
});

test('remaining label rounds up to whole minutes', () => {
  const now = 1_000_000;
  const at = (ms) => quotaRemainingLabel(now + ms, now);
  assert.equal(at((2 * 60 + 15) * 60_000), '2h 15m');
  assert.equal(at((2 * 60 + 5) * 60_000), '2h 05m');
  assert.equal(at(2 * 3_600_000), '2h');
  assert.equal(at(5 * 60_000 - 1), '5m');
  assert.equal(at(1), '1m');
  assert.equal(at((26 * 60 + 15) * 60_000), '1d 02h 15m');
  assert.equal(at(-5), translate('Under 1m'));
});

test('reset label is HH:mm today and carries the day otherwise', () => {
  const now = new Date(2026, 9, 12, 9, 0).getTime();
  assert.equal(quotaResetLabel(new Date(2026, 9, 12, 18, 40).getTime(), now), '18:40');
  assert.equal(quotaResetLabel(new Date(2026, 9, 13, 3, 5).getTime(), now), '10/13 03:05');
});

test('account guidance needs a manual roster with another signed-in account', () => {
  const accounts = [
    { id: 'a', authenticated: true },
    { id: 'b', authenticated: true },
  ];
  assert.equal(rosterOffersOtherAccount({ policy: 'manual', selectedId: 'a', accounts }), true);
  assert.equal(rosterOffersOtherAccount({ auto: false, selectedId: 'a', accounts }), true, 'legacy auto off');
  assert.equal(rosterOffersOtherAccount({ policy: 'limit', selectedId: 'a', accounts }), false, 'rotation does it');
  assert.equal(rosterOffersOtherAccount({ selectedId: 'a', accounts }), false, 'no policy: limit');
  assert.equal(rosterOffersOtherAccount({ policy: 'manual', selectedId: 'a', accounts: accounts.slice(0, 1) }), false);
  assert.equal(
    rosterOffersOtherAccount({
      policy: 'manual',
      selectedId: 'a',
      accounts: [
        accounts[0],
        { id: 'b', authenticated: true, reauthRequired: true },
        { id: 'c', authenticated: false },
      ],
    }),
    false,
    'signed-out accounts do not count'
  );
  assert.equal(rosterOffersOtherAccount(null), false);
});
