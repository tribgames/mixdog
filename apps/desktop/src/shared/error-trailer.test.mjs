import assert from 'node:assert/strict';
import test from 'node:test';

import {
  displayErrorMessage,
  errorParams,
  ipcErrorEnvelope,
  ipcErrorFromEnvelope,
  withoutErrorTrailer,
} from './coded-error.ts';
import { roomErrorCode, roomMemberSwitchedOffError } from './room-error-codes.ts';
import { scheduleErrorCode } from './schedule-error-codes.ts';

/** What the page holds after `contextBridge`: the message only. */
const bridged = (error) => new Error(error.message);

const taken = () =>
  Object.assign(new Error('A schedule named "b" already exists.'), {
    code: 'SCHEDULE_NAME_TAKEN',
    details: { name: 'b' },
  });
const carried = (error) => bridged(ipcErrorFromEnvelope(structuredClone(ipcErrorEnvelope(error))));

test('a schedule and a room refusal carry code and params across the bridge, and read back clean', () => {
  const schedule = carried(taken());
  assert.equal(scheduleErrorCode(schedule), 'SCHEDULE_NAME_TAKEN');
  assert.deepEqual(errorParams(schedule), { name: 'b' });
  assert.equal(displayErrorMessage(schedule), 'A schedule named "b" already exists.');
  assert.equal(withoutErrorTrailer(schedule).message, 'A schedule named "b" already exists.');
  assert.equal(withoutErrorTrailer(schedule).code, 'SCHEDULE_NAME_TAKEN');
  const room = carried(roomMemberSwitchedOffError('Bench'));
  assert.equal(roomErrorCode(room), 'ROOM_MEMBER_SWITCHED_OFF');
  assert.deepEqual(errorParams(room), { name: 'Bench' });
  assert.equal(displayErrorMessage(room), '"Bench" is switched off.');
  assert.equal(scheduleErrorCode(room), undefined, 'a room code is not a schedule code');
});
