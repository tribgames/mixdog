import assert from 'node:assert/strict';
import test from 'node:test';

import {
  canReuseStoredRemoteClientRegistration,
  deviceTakenMessage,
  isDeviceTakenClose,
  isInvalidRemotePairingClose,
} from './remote-pairing-recovery.ts';

test('with device keys on, a PC refusing this device because another device took its place ends the pairing with its own plain message', () => {
  const taken = { code: 4004, reason: "another device took this device's place" };
  assert.equal(isDeviceTakenClose(taken, true), true);
  assert.equal(isInvalidRemotePairingClose(taken, true), true);
  assert.match(deviceTakenMessage(), /another device has taken over this device/iu);
  assert.match(deviceTakenMessage(), /remove this device, then pair it again/iu);
  for (const other of [
    { code: 4004, reason: 'relay encryption authentication failed' },
    { code: 4003, reason: "another device took this device's place" },
    { code: 4004, reason: 'handshake timeout' },
  ]) {
    assert.equal(isDeviceTakenClose(other, true), false, JSON.stringify(other));
  }
});

test('with device keys off that close is transient, as 1.5.5 classifies it: the pairing is kept', () => {
  const taken = { code: 4004, reason: "another device took this device's place" };
  assert.equal(isDeviceTakenClose(taken, false), false);
  assert.equal(isInvalidRemotePairingClose(taken, false), false);
  for (const [code, reason, lost] of [
    [4003, '', true],
    [4005, '', true],
    [4004, 'relay encryption authentication failed', true],
    [4004, 'invalid encrypted relay frame', true],
    [4004, 'device key withheld', false],
    [4004, 'device key unavailable', false],
    [1002, 'device key withheld', false],
  ]) {
    assert.equal(isInvalidRemotePairingClose({ code, reason }, false), lost, `${code} ${reason}`);
  }
});

const credential = 'a'.repeat(64);

test('a previously verified PWA dials its stored browser credential directly', () => {
  assert.equal(
    canReuseStoredRemoteClientRegistration({
      everPaired: true,
      token: credential,
      hasE2eePairing: true,
    }),
    true
  );
});

test('a first QR bootstrap still performs browser registration', () => {
  assert.equal(
    canReuseStoredRemoteClientRegistration({
      everPaired: false,
      token: credential,
      hasE2eePairing: true,
    }),
    false
  );
});

test('incomplete or malformed stored pairing material is never reused', () => {
  assert.equal(
    canReuseStoredRemoteClientRegistration({
      everPaired: true,
      token: 'not-a-client-token',
      hasE2eePairing: true,
    }),
    false
  );
  assert.equal(
    canReuseStoredRemoteClientRegistration({
      everPaired: true,
      token: credential,
      hasE2eePairing: false,
    }),
    false
  );
});
