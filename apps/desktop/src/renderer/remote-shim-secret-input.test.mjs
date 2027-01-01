import assert from 'node:assert/strict';
import test from 'node:test';

import { handoffValueOf, INSTEAD_LEAD, insteadDecision, insteadWordsOf } from '../shared/handoff-answer.ts';
import { withPhoneApi } from './test-support/phone-api-rig.mjs';

test("a finished hand-off's result reads back the person's own words", () => {
  assert.equal(insteadWordsOf(`${INSTEAD_LEAD}keep the price`), 'keep the price');
  assert.equal(insteadWordsOf('User pressed Done'), null);
  assert.equal(insteadDecision('  '), null);
});

test('a card names the value and where the core says it goes', () => {
  const value = { requestId: 'secret_step-12345678', name: 'token', destination: 'https://a.com/in' };
  assert.deepEqual(handoffValueOf({ value }), value);
  assert.equal(handoffValueOf({ value: { ...value, destination: undefined } }).destination, '');
});

test('a paired phone gives the value a takeover ends in while its host takes it, ahead of the view sync', async () => {
  await withPhoneApi(
    { provideHandoffValue: () => true },
    async ({ ctx, api, calls }) => {
      assert.equal(api.provideHandoffValue, undefined, 'a host that does not say so is asked on the PC');
      ctx.peerSecretInput = true;
      assert.equal(await api.provideHandoffValue('secret_step-12345678', 'token'), true);
      assert.deepEqual(calls, [{ method: 'provideHandoffValue', params: ['secret_step-12345678', 'token'] }]);
    },
    { synced: () => new Promise(() => {}) }
  );
});

test('a typed answer is offered only where the host says it takes `instead`, which a 1.5.10 host does not', async () => {
  await withPhoneApi({}, async ({ ctx, api }) => {
    assert.equal(api.remoteInsteadRefused, true);
    ctx.peerApprovalInstead = true;
    assert.equal(api.remoteInsteadRefused, false);
  });
});

test('paired clients can cancel a handoff or approve ordinary work but never answer a secret card', async () => {
  await withPhoneApi(
    { provideSecretInput: () => true, resolveToolApprovalForSession: () => true },
    async ({ ctx, api, calls }) => {
      ctx.e2eePairing = { version: 1, serverPublicKey: 'fake-key', pairingSecret: 'fake-pairing' };
      ctx.peerSecretInput = true;
      assert.equal(typeof api.provideSecretInput, 'undefined', 'the flag does not enable the credential field');

      const cancel = { approved: false, response: 'skip' };
      const allow = { approved: true };
      const instead = insteadDecision('  keep the price ');
      assert.deepEqual(instead, { approved: false, response: 'instead', reply: 'keep the price' });
      assert.equal(await api.resolveToolApprovalForSession('session', 'handoff', instead), true);
      assert.equal(await api.resolveToolApprovalForSession('session', 'handoff', cancel), true);
      assert.equal(await api.resolveToolApprovalForSession('session', 'ordinary', allow), true);
      assert.deepEqual(calls, [
        { method: 'resolveToolApprovalForSession', params: ['session', 'handoff', instead] },
        { method: 'resolveToolApprovalForSession', params: ['session', 'handoff', cancel] },
        { method: 'resolveToolApprovalForSession', params: ['session', 'ordinary', allow] },
      ]);
    }
  );
});
