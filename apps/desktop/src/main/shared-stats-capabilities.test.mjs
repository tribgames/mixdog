import assert from 'node:assert/strict';
import test from 'node:test';

import { DESKTOP_READ_CAPABILITIES } from '../shared/contract-capabilities.ts';
import { remoteCapabilityBlocked } from '../shared/remote-blocked-capabilities.ts';
import { requiredDesktopCapabilityReadRequests, requiredDesktopCapabilityRequest } from './ipc-capability-request.ts';

test('the statistics are read and joined on the PC and on a phone, and joining is no read', () => {
  const read = { capability: 'getSharedStats', args: [{}] };
  assert.deepEqual(requiredDesktopCapabilityReadRequests([read]), [read]);
  for (const enabled of [true, false]) {
    const join = { capability: 'setStatsSharing', args: [enabled] };
    assert.deepEqual(requiredDesktopCapabilityRequest(join), join);
  }
  for (const args of [[], ['true'], [1], [true, 'more']]) {
    assert.throws(
      () => requiredDesktopCapabilityRequest({ capability: 'setStatsSharing', args }),
      JSON.stringify(args)
    );
  }
  assert.equal(DESKTOP_READ_CAPABILITIES.includes('setStatsSharing'), false);
  for (const name of ['getSharedStats', 'setStatsSharing']) assert.equal(remoteCapabilityBlocked(name), false, name);
});
