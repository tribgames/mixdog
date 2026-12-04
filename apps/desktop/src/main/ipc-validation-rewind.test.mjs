import assert from 'node:assert/strict';
import test from 'node:test';

import { requiredDesktopCapabilityRequest } from './ipc-capability-request.ts';

test('rewind accepts optional file and change options', () => {
  assert.doesNotThrow(() => requiredDesktopCapabilityRequest({ capability: 'rewindToItem', args: ['item-1'] }));
  assert.doesNotThrow(() =>
    requiredDesktopCapabilityRequest({ capability: 'rewindToItem', args: ['item-1', { revertChanges: true }] })
  );
  assert.doesNotThrow(() =>
    requiredDesktopCapabilityRequest({
      capability: 'rewindToItem',
      args: ['item-1', { restoreFiles: false, revertChanges: true }],
    })
  );
  for (const args of [
    [],
    ['item-1', { revertChanges: 'yes' }],
    ['item-1', { restoreFiles: 1 }],
    ['item-1', { unknown: true }],
    ['item-1', null],
    ['item-1', {}, 'extra'],
  ]) {
    assert.throws(() => requiredDesktopCapabilityRequest({ capability: 'rewindToItem', args }), TypeError);
  }
});
