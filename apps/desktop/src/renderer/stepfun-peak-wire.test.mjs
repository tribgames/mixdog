import assert from 'node:assert/strict';
import test from 'node:test';

import { createSettingsApi } from './core-direct/api-settings.ts';

test('the direct settings API sends the validated peak policy as one capability argument', async () => {
  const calls = [];
  const policy = {
    mode: 'switch',
    alternate: { provider: 'openai', model: 'gpt-5', effort: 'high' },
  };
  const reply = { peakPolicy: policy };
  const connection = {
    call: async (method, params) => {
      calls.push({ method, params });
      return reply;
    },
    onEvent: () => () => undefined,
    snapshot: () => ({ status: 'ready', entries: [] }),
  };
  const api = createSettingsApi({
    connection,
    window: () => undefined,
    pcClient: () => null,
    call: connection.call,
    setSender() {},
  });
  assert.equal(await api.setStepFunPeakPolicy(policy), reply);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'account/setStepFunPeakPolicy');
  assert.equal(typeof calls[0].params.opId, 'string');
  assert.ok(calls[0].params.opId.length > 0);
  assert.deepEqual(calls[0].params.policy, policy);
  assert.equal(Object.hasOwn(calls[0].params, 'threadId'), false);
});
