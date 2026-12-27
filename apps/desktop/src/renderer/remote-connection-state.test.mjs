import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['Event', 'navigator'],
});

const {
  clearRemoteConnectionState,
  REMOTE_DESKTOP_OFFLINE_CLOSE,
  setRemoteConnectionState,
} = await import('./remote-connection-state.ts');
const { RemoteConnectionBanner, useRemoteConnectionLine, useRemoteSendBlocked } = await import(
  './RemoteConnectionBanner.tsx'
);
const { isInvalidRemotePairingClose } = await import('./remote-pairing-recovery.ts');

// The threshold timers are the whole contract of the outage clock, so they
// are driven by hand instead of waiting out real seconds: `pendingDisconnect`
// is the 10s countdown, `pendingRecovery` the 3s connected hold and
// `pendingFailure` the 30s connecting wait before transitioning to failed.
async function withBanner(run) {
  clearRemoteConnectionState();
  const mount = document.querySelector('main');
  const root = createRoot(mount);
  const ids = { pendingDisconnect: 987654, pendingRecovery: 987655, pendingFailure: 987656 };
  const byDelay = { 10000: 'pendingDisconnect', 3000: 'pendingRecovery', 30000: 'pendingFailure' };
  const realSetTimeout = window.setTimeout;
  const realClearTimeout = window.clearTimeout;
  const timers = { pendingDisconnect: null, pendingRecovery: null, pendingFailure: null };
  let latestPhase = 'hidden';
  let latestBlocked = false;
  function Probe() {
    latestPhase = useRemoteConnectionLine().phase;
    latestBlocked = useRemoteSendBlocked();
    return null;
  }
  window.setTimeout = (fn, ms) => {
    const name = byDelay[ms];
    if (!name) return realSetTimeout(fn, ms);
    timers[name] = fn;
    return ids[name];
  };
  window.clearTimeout = (id) => {
    const name = Object.keys(ids).find((key) => ids[key] === id);
    if (name) timers[name] = null;
    else realClearTimeout(id);
  };
  const fire = async (name) => {
    const fn = timers[name];
    assert.ok(fn, `${name} is armed`);
    timers[name] = null;
    await act(async () => fn());
  };
  const setState = async (state) => {
    await act(async () => setRemoteConnectionState(state));
  };
  const phaseOf = () => latestPhase;
  const sendBlocked = () => latestBlocked;
  try {
    await act(async () => {
      root.render(
        React.createElement(
          React.Fragment,
          null,
          React.createElement(RemoteConnectionBanner),
          React.createElement(Probe)
        )
      );
    });
    assert.equal(document.querySelector('.composer-connection-line'), null);
    assert.equal(document.querySelector('.remote-boot-line'), null);
    assert.equal(phaseOf(), 'hidden');
    assert.equal(sendBlocked(), false);
    await run({ timers, fire, setState, phaseOf, sendBlocked });
  } finally {
    window.setTimeout = realSetTimeout;
    window.clearTimeout = realClearTimeout;
    await act(async () => root.unmount());
    clearRemoteConnectionState();
  }
}

// A redial that lands straight in a healthy view sync, with no 'connected'
// in between: the link is up, so the countdown it started counts no further.
test('a redial that goes straight into a healthy sync never blocks sends', async () => {
  await withBanner(async ({ timers, fire, setState, phaseOf }) => {
    await setState('connecting');
    assert.ok(timers.pendingDisconnect);
    await setState('syncing');
    assert.ok(timers.pendingRecovery, 'a healthy sync holds toward recovery');
    await fire('pendingDisconnect');
    assert.equal(phaseOf(), 'hidden', 'an expired countdown stays hidden while the link is up');
    await fire('pendingRecovery');
    assert.equal(timers.pendingDisconnect, null);
    await setState('connected');
    assert.equal(phaseOf(), 'hidden');
  });
  // A countdown that expired during a short healthy sync surfaces only if
  // the link really drops again.
  await withBanner(async ({ fire, setState, phaseOf }) => {
    await setState('connecting');
    await setState('syncing');
    await fire('pendingDisconnect');
    assert.equal(phaseOf(), 'hidden');
    await setState('reconnecting');
    assert.equal(phaseOf(), 'connecting');
  });
});

test('a link still down after connecting for a while transitions to failed', async () => {
  await withBanner(async ({ timers, fire, setState, phaseOf, sendBlocked }) => {
    await setState('reconnecting');
    await fire('pendingDisconnect');
    assert.equal(phaseOf(), 'connecting');
    assert.equal(sendBlocked(), true);
    assert.ok(timers.pendingFailure);
    await setState('connected');
    assert.equal(phaseOf(), 'hidden');
    assert.equal(sendBlocked(), false);
    assert.equal(timers.pendingFailure, null, 'a connection cancels a pending failure timer');
  });
  await withBanner(async ({ timers, fire, setState, phaseOf, sendBlocked }) => {
    await setState('reconnecting');
    await fire('pendingDisconnect');
    assert.equal(phaseOf(), 'connecting');
    assert.equal(sendBlocked(), true);
    assert.ok(timers.pendingFailure);
    await fire('pendingFailure');
    assert.equal(phaseOf(), 'failed');
    assert.equal(sendBlocked(), true);
    assert.equal(document.querySelector('.composer-connection-line'), null);
    await setState('connected');
    assert.equal(phaseOf(), 'hidden');
    assert.equal(sendBlocked(), false);
  });
});

test('the PC-offline close is transient and keeps the stored pairing', () => {
  for (const deviceKeys of [false, true]) {
    assert.equal(
      isInvalidRemotePairingClose({ code: REMOTE_DESKTOP_OFFLINE_CLOSE, reason: 'desktop offline' }, deviceKeys),
      false
    );
    assert.equal(isInvalidRemotePairingClose({ code: 4005, reason: '' }, deviceKeys), true);
  }
});

test('only real authentication failures drop the pairing; a redial race never does', () => {
  for (const deviceKeys of [false, true]) {
    const close = (reason) => isInvalidRemotePairingClose({ code: 4004, reason }, deviceKeys);
    assert.equal(close('relay encryption authentication failed'), true);
    assert.equal(close('invalid encrypted relay frame'), true);
    assert.equal(close('relay encryption handshake required'), false);
    assert.equal(close('relay encryption handshake timed out'), false);
    // The PC's device-key closes: the phone redials with its pairing kept.
    assert.equal(close('paired devices are being listed'), false);
    assert.equal(close('this device answers with its device key'), false);
    assert.equal(close('device key bound'), false);
    assert.equal(close('device key not recorded'), false);
  }
});
