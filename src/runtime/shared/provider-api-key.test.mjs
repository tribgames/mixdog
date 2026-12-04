import assert from 'node:assert/strict';
import test from 'node:test';
import { AGENT_PROVIDER_ENV, agentApiKeyEnvName } from './provider-api-key.mjs';

test('StepFun resolves its own environment variable and keychain account', () => {
  const previous = process.env.STEPFUN_API_KEY;
  try {
    delete process.env.STEPFUN_API_KEY;
    assert.equal(AGENT_PROVIDER_ENV.stepfun, 'STEPFUN_API_KEY');
    assert.equal(agentApiKeyEnvName('stepfun'), null);
    process.env.STEPFUN_API_KEY = 'stepfun-test-key';
    assert.equal(agentApiKeyEnvName('stepfun'), 'STEPFUN_API_KEY');
    assert.equal(agentApiKeyEnvName('custom-3a0a4087-6536-41be-9887-8c5fa2f62b32'), null);
  } finally {
    if (previous === undefined) delete process.env.STEPFUN_API_KEY;
    else process.env.STEPFUN_API_KEY = previous;
  }
});
