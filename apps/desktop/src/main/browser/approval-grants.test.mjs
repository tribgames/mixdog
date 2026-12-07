import assert from 'node:assert/strict';
import test from 'node:test';

import { createBrowserApprovalGrants } from './approval-grants.ts';

function service(rows) {
  const calls = [];
  return {
    calls,
    readCapabilities: async (requests) => {
      calls.push(['read', requests[0].capability, requests[0].args]);
      return [{ ok: true, value: rows }];
    },
    invokeCapability: async (capability, args) => {
      calls.push(['write', capability, args]);
      return { value: null };
    },
  };
}

test('grants read and write per-kind browser allows as well as existing site grants', async () => {
  const host = service([
    { action: 'browser_site:https://hackernoon.com', mode: 'allow', rememberable: true },
    { action: 'browser_submit', mode: 'allow', rememberable: true },
    { action: 'browser_post', mode: 'ask', rememberable: true },
    { action: 'browser_upload', mode: 'allow', rememberable: true },
  ]);
  const grants = createBrowserApprovalGrants(host);
  assert.equal(await grants.isAllowed('marketer', ['browser_site:https://hackernoon.com']), true);
  assert.equal(await grants.isAllowed('marketer', ['browser_site:https://other.example']), false);
  assert.equal(await grants.isAllowed('marketer', ['browser_submit']), true);
  assert.equal(await grants.isAllowed('marketer', ['browser_upload']), true);
  assert.equal(await grants.isAllowed('marketer', ['browser_post']), false);
  assert.equal(await grants.isAllowed('marketer', ['browser_submit', 'browser_post']), false);
  assert.deepEqual(host.calls[0], ['read', 'getAgentPermissions', ['marketer']]);
  await grants.remember('marketer', ['browser_submit', 'browser_post']);
  assert.deepEqual(
    host.calls.filter(([kind]) => kind === 'write'),
    [
      ['write', 'setAgentPermission', ['marketer', 'browser_submit', 'allow']],
      ['write', 'setAgentPermission', ['marketer', 'browser_post', 'allow']],
    ]
  );
});

test('audit writes bot, action and decision only, one line per action, and never throws', async () => {
  const host = service([]);
  const grants = createBrowserApprovalGrants(host);
  await grants.audit('marketer', ['browser_submit', 'browser_post'], 'granted');
  assert.deepEqual(host.calls, [
    ['write', 'recordAgentApprovalAudit', ['marketer', 'browser_submit', 'granted']],
    ['write', 'recordAgentApprovalAudit', ['marketer', 'browser_post', 'granted']],
  ]);
  const broken = createBrowserApprovalGrants({
    readCapabilities: async () => [],
    invokeCapability: async () => {
      throw new Error('audit down');
    },
  });
  await broken.audit('marketer', ['browser_submit'], 'approve');
});

test('Allow all actions is read from the runtime developer settings view', async () => {
  const view = (enabled) => ({
    sections: [
      { id: 'providers', options: [{ id: 'cursorOAuth', enabled: true }] },
      { id: 'approvals', options: [{ id: 'allowAllActions', enabled }] },
    ],
  });
  const host = service(view(true));
  assert.equal(await createBrowserApprovalGrants(host).allowsAllActions(), true);
  assert.deepEqual(host.calls[0], ['read', 'getDeveloperSettings', []]);
  assert.equal(await createBrowserApprovalGrants(service(view(false))).allowsAllActions(), false);
  // Only that option counts: another enabled option, or no view, is off.
  assert.equal(
    await createBrowserApprovalGrants(
      service({ sections: [{ options: [{ id: 'cursorOAuth', enabled: true }] }] })
    ).allowsAllActions(),
    false
  );
  assert.equal(await createBrowserApprovalGrants(service(null)).allowsAllActions(), false);
});

test('a failing capability read is an error, never an allow', async () => {
  const grants = createBrowserApprovalGrants({
    readCapabilities: async () => [{ ok: false, error: 'daemon down' }],
    invokeCapability: async () => ({ value: null }),
  });
  await assert.rejects(grants.isAllowed('marketer', ['browser_site:https://example.test']), /daemon down/);
});
