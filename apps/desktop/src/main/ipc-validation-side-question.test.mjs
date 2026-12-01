import assert from 'node:assert/strict';
import test from 'node:test';

import { DESKTOP_CAPABILITIES, DESKTOP_READ_CAPABILITIES } from '../shared/contract.ts';
import { requiredDesktopCapabilityReadRequests, requiredDesktopCapabilityRequest } from './ipc-capability-request.ts';
test('/btw capabilities: askSide takes one question and whether it is a background one, cancelSide nothing', () => {
  for (const capability of ['askSide', 'cancelSide']) {
    assert.equal(DESKTOP_CAPABILITIES.includes(capability), true);
    assert.equal(DESKTOP_READ_CAPABILITIES.includes(capability), false);
  }
  assert.deepEqual(requiredDesktopCapabilityRequest({ capability: 'askSide', args: ['Why?'], sessionId: 's' }), {
    capability: 'askSide',
    args: ['Why?'],
    sessionId: 's',
  });
  assert.deepEqual(
    requiredDesktopCapabilityRequest({ capability: 'askSide', args: ['Guess', true], sessionId: 's' }).args,
    ['Guess', true]
  );
  for (const args of [[], [''], ['   '], [3], ['a', 'b'], ['a', true, 1]]) {
    assert.throws(() => requiredDesktopCapabilityRequest({ capability: 'askSide', args }), TypeError);
  }
  assert.doesNotThrow(() => requiredDesktopCapabilityRequest({ capability: 'cancelSide', sessionId: 's' }));
  assert.throws(() => requiredDesktopCapabilityRequest({ capability: 'cancelSide', args: ['x'] }), TypeError);
  assert.throws(
    () => requiredDesktopCapabilityReadRequests([{ capability: 'askSide', args: ['Why?'] }]),
    /not read-only/
  );
});
