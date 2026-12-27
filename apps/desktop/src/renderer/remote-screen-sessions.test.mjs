import assert from 'node:assert/strict';
import test from 'node:test';
import { withPhoneApi } from './test-support/phone-api-rig.mjs';

test('a refused approval answer on the phone asks its own client to republish the projection, and only when asked fresh', async () => {
  await withPhoneApi({ refreshSessionState: () => true }, async ({ api, calls }) => {
    assert.equal(await api.resyncSessionState('s1', { fresh: true }), true);
    assert.deepEqual(calls, [{ method: 'refreshSessionState', params: ['s1'] }]);
    assert.equal(api.resyncSessionState('s1'), undefined, 'a plain resync stays a no-op here');
    assert.equal(calls.length, 1);
  });
});
