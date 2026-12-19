import assert from 'node:assert/strict';
import test from 'node:test';

import { DESKTOP_CAPABILITIES, DESKTOP_READ_CAPABILITIES } from '../shared/contract.ts';
import { SECTION_READS } from '../renderer/settings/capability-data.ts';
import { CAPTURE_SETTINGS_VALUES } from './capture-host.ts';
import { requiredDesktopCapabilityReadRequests, requiredDesktopCapabilityRequest } from './ipc-capability-request.ts';

test('the heartbeat getter is a read capability and the setter a registered non-read one', () => {
  assert.equal(DESKTOP_CAPABILITIES.includes('getHeartbeatSettings'), true);
  assert.equal(DESKTOP_CAPABILITIES.includes('setHeartbeatEnabled'), true);
  assert.equal(DESKTOP_READ_CAPABILITIES.includes('getHeartbeatSettings'), true);
  assert.equal(DESKTOP_READ_CAPABILITIES.includes('setHeartbeatEnabled'), false, 'a write is never a read');
  // Once each: a duplicate would shadow or double-register the route.
  for (const list of [DESKTOP_CAPABILITIES, DESKTOP_READ_CAPABILITIES]) {
    for (const name of ['getHeartbeatSettings', 'setHeartbeatEnabled']) {
      assert.ok(list.filter((entry) => entry === name).length <= 1, name);
    }
  }
});

test('the settings page no longer reads the heartbeat section; a bot profile reads it by agent id in a batch', () => {
  assert.deepEqual(
    SECTION_READS.filter(([key]) => key === 'heartbeat'),
    []
  );
  const [read, agentRead] = requiredDesktopCapabilityReadRequests([
    { capability: 'getHeartbeatSettings', args: [] },
    { capability: 'getHeartbeatSettings', args: ['marketer'] },
  ]);
  assert.equal(read.capability, 'getHeartbeatSettings');
  assert.deepEqual(agentRead, { capability: 'getHeartbeatSettings', args: ['marketer'] });
  assert.throws(
    () => requiredDesktopCapabilityReadRequests([{ capability: 'setHeartbeatEnabled', args: [true] }]),
    /not read-only/
  );
  // The screenshot host answers the section too, in the shape the panel reads.
  assert.deepEqual(CAPTURE_SETTINGS_VALUES.getHeartbeatSettings, { heartbeat: false, intervalMinutes: 60 });
});

test('getHeartbeatSettings takes an optional agent id; setHeartbeatEnabled takes a boolean and optional agent id', () => {
  assert.deepEqual(requiredDesktopCapabilityRequest({ capability: 'getHeartbeatSettings' }), {
    capability: 'getHeartbeatSettings',
    args: [],
  });
  for (const args of [[], ['lead'], ['marketer.v1']]) {
    assert.deepEqual(requiredDesktopCapabilityRequest({ capability: 'getHeartbeatSettings', args }).args, args);
  }
  for (const args of [[true], [false], [null], [''], ['   '], [123], [{}], ['a'.repeat(201)], ['a', 'b']]) {
    assert.throws(
      () => requiredDesktopCapabilityRequest({ capability: 'getHeartbeatSettings', args }),
      TypeError,
      JSON.stringify(args)
    );
  }
  for (const args of [[true], [false], [true, 'lead'], [false, 'marketer']]) {
    assert.deepEqual(requiredDesktopCapabilityRequest({ capability: 'setHeartbeatEnabled', args }).args, args);
  }
  for (const args of [
    [],
    [true, true],
    [true, false],
    [true, null],
    [true, ''],
    [true, '   '],
    [true, 'a'.repeat(201)],
    [true, 'a', 'b'],
    ['true'],
    ['false'],
    [1],
    [0],
    [null],
    [{}],
    [[]],
  ]) {
    assert.throws(
      () => requiredDesktopCapabilityRequest({ capability: 'setHeartbeatEnabled', args }),
      TypeError,
      JSON.stringify(args)
    );
  }
  assert.throws(() => requiredDesktopCapabilityRequest({ capability: 'setHeartbeatEnabled' }), TypeError);
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'setHeartbeatEnabled', args: ['yes'] }),
    /boolean/
  );
  assert.throws(
    () => requiredDesktopCapabilityRequest({ capability: 'setHeartbeatEnabledX', args: [true] }),
    TypeError
  );
});

test('setHeartbeatInterval is a registered non-read capability taking one of the fixed minute choices and optional agent id', () => {
  assert.equal(DESKTOP_CAPABILITIES.includes('setHeartbeatInterval'), true);
  assert.equal(DESKTOP_READ_CAPABILITIES.includes('setHeartbeatInterval'), false);
  assert.throws(
    () => requiredDesktopCapabilityReadRequests([{ capability: 'setHeartbeatInterval', args: [60] }]),
    /not read-only/
  );
  assert.deepEqual(CAPTURE_SETTINGS_VALUES.getHeartbeatSettings, { heartbeat: false, intervalMinutes: 60 });
  for (const minutes of [30, 60, 120, 240]) {
    assert.deepEqual(requiredDesktopCapabilityRequest({ capability: 'setHeartbeatInterval', args: [minutes] }).args, [
      minutes,
    ]);
    assert.deepEqual(
      requiredDesktopCapabilityRequest({ capability: 'setHeartbeatInterval', args: [minutes, 'marketer'] }).args,
      [minutes, 'marketer']
    );
  }
  for (const args of [
    [],
    [45],
    [0],
    [-30],
    ['60'],
    [60.5],
    [null],
    [NaN],
    [Infinity],
    [{}],
    [60, 60],
    [60, null],
    [60, ''],
    [60, '   '],
    [60, 'a'.repeat(201)],
    [60, 'a', 'b'],
  ]) {
    assert.throws(
      () => requiredDesktopCapabilityRequest({ capability: 'setHeartbeatInterval', args }),
      TypeError,
      JSON.stringify(args)
    );
  }
});
