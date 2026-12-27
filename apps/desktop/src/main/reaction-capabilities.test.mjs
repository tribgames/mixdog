import assert from 'node:assert/strict';
import test from 'node:test';
import { SECTION_READS } from '../renderer/settings/capability-data.ts';
import { CAPTURE_SETTINGS_VALUES } from './capture-host.ts';
import { requiredDesktopCapabilityReadRequests } from './ipc-capability-request.ts';

test('the settings page reads the reactions section with the getter, which is readable in a batch', () => {
  assert.deepEqual(
    SECTION_READS.filter(([key]) => key === 'reactions'),
    [['reactions', 'getReactionSettings']]
  );
  const [read] = requiredDesktopCapabilityReadRequests([{ capability: 'getReactionSettings', args: [] }]);
  assert.equal(read.capability, 'getReactionSettings');
  assert.throws(
    () => requiredDesktopCapabilityReadRequests([{ capability: 'setReactionsEnabled', args: [true] }]),
    /not read-only/
  );
  assert.deepEqual(CAPTURE_SETTINGS_VALUES.getReactionSettings, { reactions: true });
});
