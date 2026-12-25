// A PC the phone app opened by itself at launch, with others saved, that this phone may not use: its page dials nothing, so
// the way back to the app's PC list is the pairing screen's own.
import assert from 'node:assert/strict';
import test from 'node:test';

import { OFFLINE_LIST_MARK } from '../../../mobile/src/open-host.ts';
import { remotePairingKeys } from './remote-pairing-recovery.ts';
import { fakeIndexedDB } from './test-support/fake-indexeddb.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const ORIGIN = 'https://relay.example';
const HOME = '0a1b2c3d4e5f60718293a4b5c6d7e8f9';

const settle = async (done) => {
  for (let i = 0; i < 200 && !done(); i += 1) await new Promise((resolve) => setTimeout(resolve, 5));
};
const button = (role) => document.querySelector(`#mixdog-remote-pairing [data-role="${role}"]`);
const title = () => document.querySelector('#mixdog-remote-pairing .mxp-title')?.textContent;

/** The relay page of HOME in the phone app, holding `stored` of its pairing. */
async function openPage(t, { hash = OFFLINE_LIST_MARK, stored = {}, claimStatus = 202 }) {
  const dom = installTestDom(t, {
    jsdom: { url: `${ORIGIN}/d/${HOME}/${hash}`, pretendToBeVisual: true },
    expose: ['localStorage', 'location', 'history', 'navigator', 'Event', 'CustomEvent'],
    globals: {
      indexedDB: fakeIndexedDB(),
      fetch: async (url) => {
        if (new URL(String(url), ORIGIN).pathname !== '/claim') return new Response('{}', { status: 200 });
        return new Response(JSON.stringify({ claimId: 'c1' }), { status: claimStatus });
      },
      WebSocket: class {
        addEventListener() {}
        removeEventListener() {}
        close() {}
        send() {}
      },
    },
  });
  const calls = [];
  dom.window.mixdogNative = {
    platform: 'ios',
    call: async (method, args) => {
      calls.push([method, args]);
      return null;
    },
  };
  const keys = remotePairingKeys(ORIGIN, HOME);
  for (const [name, value] of Object.entries(stored)) localStorage.setItem(keys[name], value);
  const { installPhoneShim } = await import('./remote-shim-boot.ts');
  installPhoneShim([]);
  await settle(() => title() !== undefined);
  return { calls, lists: () => calls.filter(([method]) => method === 'openHostPicker').length };
}

for (const [state, stored] of [
  ['its sign-in was lost', { browserId: 'browser-1', paired: '1' }],
  ['its key is missing', { browserId: 'browser-1', token: 'a'.repeat(64) }],
]) {
  test(`the PC opened at launch, when ${state}: Cancel opens the app's PC list`, async (t) => {
    const page = await openPage(t, { stored });
    assert.ok(button('ask'), title());
    assert.equal(page.lists(), 0);
    button('back').click();
    assert.equal(page.lists(), 1);
  });
}

test('the PC opened at launch, not approved yet: canceling its request leads to the PC list', async (t) => {
  const page = await openPage(t, {});
  await settle(() => title() === 'Allow it on your PC');
  button('cancel').click();
  assert.equal(page.lists(), 0);
  button('back').click();
  assert.equal(page.lists(), 1);
});

test('the PC opened at launch, not approved and offline: the PC list opens by itself', async (t) => {
  const page = await openPage(t, { claimStatus: 503 });
  await settle(() => page.lists() > 0);
  assert.equal(page.lists(), 1);
  button('cancel').click();
});

test('a PC the user is pairing waits for it as it did, offline included', async (t) => {
  const page = await openPage(t, { hash: '', claimStatus: 503 });
  await settle(() => title() === 'Waiting for your PC');
  assert.equal(title(), 'Waiting for your PC');
  assert.equal(page.lists(), 0);
  button('cancel').click();
  assert.equal(button('back'), null);
});

test('a page refused for its version leads to the PC list, after its reload too', async (t) => {
  await openPage(t, {});
  const { createRemotePairingScreen } = await import('./remote-pairing-screen.ts');
  let lists = 0;
  let kept = 0;
  const show = createRemotePairingScreen({
    deviceId: HOME,
    pcList: () => ({
      open: () => {
        lists += 1;
      },
      keepAcrossReload: () => {
        kept += 1;
      },
    }),
  });
  show('', false, 'Version mismatch', { version: '9.9.9', open: async () => true });
  button('update').click();
  assert.equal(kept, 1);
  show('', false, 'Version mismatch', { version: '9.9.9', open: async () => true });
  button('back').click();
  assert.equal(lists, 1);
});

test('the app is told once this PC connected', async (t) => {
  const page = await openPage(t, {});
  const { REMOTE_CONNECTION_READY_EVENT } = await import('./remote-shim-state.ts');
  const told = () => page.calls.filter(([method]) => method === 'pcConnected');
  assert.deepEqual(told(), []);
  window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT));
  assert.deepEqual(told(), [['pcConnected', { hostId: HOME }]]);
  button('cancel')?.click();
});
