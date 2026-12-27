import assert from 'node:assert/strict';
import test from 'node:test';

import { DESKTOP_IPC } from '../../shared/contract.ts';
import { connectionFeatureGate } from '../connections/feature-gates.ts';

test('a server window refuses the decide channel', () => {
  assert.equal(connectionFeatureGate('local', DESKTOP_IPC.browserApprovalDecide), null);
  assert.equal(connectionFeatureGate('ssh', DESKTOP_IPC.browserApprovalDecide)?.code, 'ssh-unsupported');
});
