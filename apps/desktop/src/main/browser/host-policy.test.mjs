import assert from 'node:assert/strict';
import test from 'node:test';
import { assertBrowserTaskCleanupContext, browserUrlPolicyFromEnvironment } from './host-policy.ts';

test('URL policy reads the private-network flag and trimmed domain list from the environment', (t) => {
  const saved = {
    net: process.env.MIXDOG_BROWSER_ALLOW_PRIVATE_NETWORK,
    domains: process.env.MIXDOG_BROWSER_ALLOWED_DOMAINS,
  };
  t.after(() => {
    for (const [key, value] of [
      ['MIXDOG_BROWSER_ALLOW_PRIVATE_NETWORK', saved.net],
      ['MIXDOG_BROWSER_ALLOWED_DOMAINS', saved.domains],
    ]) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  });
  process.env.MIXDOG_BROWSER_ALLOW_PRIVATE_NETWORK = 'Yes';
  process.env.MIXDOG_BROWSER_ALLOWED_DOMAINS = ' a.test, ,b.test ';
  assert.deepEqual(browserUrlPolicyFromEnvironment({ remote: true }), {
    allowPrivateNetwork: true,
    allowedDomains: ['a.test', 'b.test'],
  });
  delete process.env.MIXDOG_BROWSER_ALLOW_PRIVATE_NETWORK;
  delete process.env.MIXDOG_BROWSER_ALLOWED_DOMAINS;
  assert.deepEqual(browserUrlPolicyFromEnvironment({ remote: true }), {
    allowPrivateNetwork: false,
    allowedDomains: [],
  });
});

test('private networks are allowed for a local session and blocked for a remote one unless the env forces them', (t) => {
  const saved = process.env.MIXDOG_BROWSER_ALLOW_PRIVATE_NETWORK;
  t.after(() => {
    if (saved === undefined) delete process.env.MIXDOG_BROWSER_ALLOW_PRIVATE_NETWORK;
    else process.env.MIXDOG_BROWSER_ALLOW_PRIVATE_NETWORK = saved;
  });
  delete process.env.MIXDOG_BROWSER_ALLOW_PRIVATE_NETWORK;
  assert.equal(browserUrlPolicyFromEnvironment({ remote: false }).allowPrivateNetwork, true);
  assert.equal(browserUrlPolicyFromEnvironment({ remote: true }).allowPrivateNetwork, false);
  process.env.MIXDOG_BROWSER_ALLOW_PRIVATE_NETWORK = '1';
  assert.equal(browserUrlPolicyFromEnvironment({ remote: true }).allowPrivateNetwork, true);
});

test('task cleanup context needs a session, a positive turn, and only the abort flag', () => {
  assert.doesNotThrow(() => assertBrowserTaskCleanupContext('s', 3, { action: 'finish_turn', aborted: true }));
  for (const [session, turn, input] of [
    ['', 3, {}],
    ['s', 0, {}],
    ['s', 1.5, {}],
    ['s', 3, { extra: 1 }],
  ]) {
    assert.throws(() => assertBrowserTaskCleanupContext(session, turn, input), /Invalid browser task cleanup context/);
  }
});
