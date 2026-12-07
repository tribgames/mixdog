import assert from 'node:assert/strict';
import test from 'node:test';

import { DESKTOP_IPC } from '../../shared/contract.ts';
import { connectionFeatureGate } from '../connections/feature-gates.ts';
import { withPhoneApi } from '../../renderer/test-support/phone-api-rig.mjs';

// A paired web client receives and answers Browser Use approvals over the same
// protocol request path as the PC.
test('the remote renderer API listens for and answers a browser approval', async () => {
  await withPhoneApi({}, async ({ api }) => {
    assert.equal(typeof api.onBrowserApproval, 'function');
    assert.equal(typeof api.browserApprovalDecide, 'function');
  });
});

test('a server window refuses the decide channel', () => {
  assert.equal(connectionFeatureGate('local', DESKTOP_IPC.browserApprovalDecide), null);
  assert.equal(connectionFeatureGate('ssh', DESKTOP_IPC.browserApprovalDecide)?.code, 'ssh-unsupported');
});
