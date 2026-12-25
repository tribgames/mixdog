// The phone app forgets a PC it cannot reach the page storage of: it leaves a cookie on the relay's origin (apps/mobile/src/main.ts
// `forgetSaved`), and the next relay page, the real phone shim here, clears that PC before it uses the storage.
import assert from 'node:assert/strict';
import test from 'node:test';

import { forgottenPcCookie } from '../../../mobile/src/hosts.ts';
import { remotePairingKeys } from './remote-pairing-recovery.ts';
import { fakeIndexedDB } from './test-support/fake-indexeddb.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const ORIGIN = 'https://relay.example';
const HOME = '0a1b2c3d4e5f60718293a4b5c6d7e8f9';
const OFFICE = 'f9e8d7c6b5a4938271605f4e3d2c1b0a';
const TICKET = 'd'.repeat(32);
const LAST_USED = 1_000;
const FORGOTTEN_AT = 2_000;
const token = (id) => id[0].repeat(64);
const pairing = (id) => ({
  token: token(id),
  e2eePublicKey: 'A'.repeat(87),
  e2eeSecret: 'B'.repeat(43),
  browserId: `browser-${id}`,
  server: ORIGIN,
});

const settle = async (done) => {
  for (let i = 0; i < 200 && !done(); i += 1) await new Promise((resolve) => setTimeout(resolve, 5));
};

/** A relay page of the phone app: Home and Office are paired on this relay (page storage and durable copy). */
async function openPage(t, { deviceId, hash = '', forgotten = [], usedAt = LAST_USED, appKeepsCookies = false }) {
  const indexedDB = fakeIndexedDB();
  const requests = [];
  const dials = [];
  const dom = installTestDom(t, {
    jsdom: { url: `${ORIGIN}/d/${deviceId}/${hash}`, pretendToBeVisual: true },
    expose: ['localStorage', 'location', 'history', 'navigator', 'Event', 'CustomEvent'],
    globals: {
      indexedDB,
      fetch: async (url, init = {}) => {
        const { pathname } = new URL(String(url), ORIGIN);
        requests.push({ path: pathname, body: init.body ? JSON.parse(init.body) : null });
        if (pathname === '/claim') return new Response(JSON.stringify({ claimId: 'c1' }), { status: 202 });
        return new Response(JSON.stringify(pathname === '/pair-code/presence' ? { online: {} } : {}), { status: 200 });
      },
      WebSocket: class {
        constructor(url) {
          dials.push(url);
        }
        addEventListener() {}
        removeEventListener() {}
        close() {}
        send() {}
      },
    },
  });
  const viewKeys = new Set([HOME, OFFICE]);
  dom.window.mixdogNative = {
    platform: 'android',
    call: async (method, args) => {
      if (method === 'getStoredViewKey') return viewKeys.has(args.hostId) ? Buffer.alloc(32, 1).toString('base64') : null;
      return method === 'dropStoredViewKey' ? viewKeys.delete(args.hostId) : null;
    },
  };
  const { saveDurablePairing, loadDurablePairing } = await import('./remote-pairing-durable.ts');
  const { createStoredViewVault } = await import('./remote-stored-view-vault.ts');
  for (const id of [HOME, OFFICE]) {
    const keys = remotePairingKeys(ORIGIN, id);
    const held = pairing(id);
    for (const [name, value] of Object.entries({ ...held, paired: '1' })) localStorage.setItem(keys[name], value);
    await saveDurablePairing(keys.token, held);
    await createStoredViewVault({ recordKey: keys.token, hostId: id, scope: id, current: () => true }).write('view');
  }
  const saved = [HOME, OFFICE].map((id) => ({ deviceId: id, name: id.slice(0, 4), lastConnectedAt: usedAt }));
  localStorage.setItem('mixdog.savedPcs', JSON.stringify(saved));
  const appCookies = new Map();
  if (appKeepsCookies) {
    dom.window.Capacitor = {
      Plugins: { CapacitorCookies: { deleteCookie: async ({ url, key }) => appCookies.delete(`${url} ${key}`) } },
    };
  }
  // As the iOS app sets a cookie: into its own storage, all of which it then copies into the web view.
  const forget = (id) => {
    const cookie = forgottenPcCookie({ url: `${ORIGIN}/d/${id}/`, deviceId: id }, FORGOTTEN_AT);
    assert.equal(cookie.url, ORIGIN);
    appCookies.set(`${cookie.url} ${cookie.key}`, `${cookie.key}=${cookie.value}`);
    const expires = new Date(Date.now() + 60_000).toUTCString();
    // biome-ignore lint/suspicious/noDocumentCookie: jsdom has no cookieStore.
    for (const kept of appCookies.values()) document.cookie = `${kept}; expires=${expires}; path=/`;
  };
  for (const id of forgotten) forget(id);
  const { installPhoneShim } = await import('./remote-shim-boot.ts');
  installPhoneShim([]);
  const durable = async (id) => (await loadDurablePairing(remotePairingKeys(ORIGIN, id).token))?.token;
  return {
    requests,
    dials,
    held: (id) => localStorage.getItem(remotePairingKeys(ORIGIN, id).token),
    durable,
    /** The durable token of a PC being cleared: undefined once it is gone. */
    durableLeft: async (id) => {
      let left = await durable(id);
      for (let i = 0; i < 200 && left; i += 1) left = await durable(id);
      return left;
    },
    offered: async () => (await (await import('./remote-saved-pcs.ts')).loadWebSwitcherPcs()).map((pc) => pc.id),
    viewKeys: () => [...viewKeys],
    views: () => [...indexedDB.databases.get('mixdog-remote-stored-view').get('views').keys()],
    forget,
  };
}

test('a forgotten PC is not offered by another PC of its relay, whose own pairing stays', async (t) => {
  const page = await openPage(t, { deviceId: OFFICE, forgotten: [HOME] });
  assert.deepEqual(await page.offered(), [OFFICE]);
  assert.deepEqual([page.held(HOME), page.held(OFFICE)], [null, token(OFFICE)]);
  assert.deepEqual([await page.durableLeft(HOME), await page.durable(OFFICE)], [undefined, token(OFFICE)]);
  assert.equal(document.cookie, '', 'done once');
  await settle(() => page.dials.length > 0);
  assert.match(page.dials[0], new RegExp(token(OFFICE)), 'the other PC connects as it did');
});

test('a forgotten PC leaves no stored view and no key of one; the other PC keeps its own', async (t) => {
  const page = await openPage(t, { deviceId: OFFICE, forgotten: [HOME] });
  await settle(() => page.views().length === 1 && page.viewKeys().length === 1);
  assert.deepEqual([page.views(), page.viewKeys()], [[remotePairingKeys(ORIGIN, OFFICE).token], [OFFICE]]);
});

for (const [how, hash, ticket] of [
  ['code', `#pair=${TICKET}&host=Home`, { ticket: TICKET }],
  ['QR code', '', {}],
]) {
  test(`pairing a forgotten PC again by ${how} asks the PC, as a first pairing does`, async (t) => {
    const page = await openPage(t, { deviceId: HOME, hash, forgotten: [HOME] });
    await settle(() => page.requests.some(({ path }) => path === '/claim'));
    assert.deepEqual(
      page.requests.filter(({ path }) => path === '/claim' || path === '/client/register').map(({ path }) => path),
      ['/claim'],
      'the old credential is not used'
    );
    const claim = page.requests.find(({ path }) => path === '/claim').body;
    assert.equal(claim.deviceId, HOME);
    assert.equal(claim.ticket, ticket.ticket);
    assert.notEqual(claim.clientId, pairing(HOME).browserId);
    assert.deepEqual(page.dials, []);
    assert.equal(document.querySelector('#mixdog-remote-pairing .mxp-title')?.textContent, 'Allow it on your PC');
    assert.equal(page.held(OFFICE), token(OFFICE));
  });
}

test('a PC used again since, through a web client that did not know the cookie, keeps its pairing', async (t) => {
  const page = await openPage(t, { deviceId: HOME, forgotten: [HOME], usedAt: FORGOTTEN_AT + 1 });
  assert.equal(page.held(HOME), token(HOME));
  assert.equal(document.cookie, '');
  await settle(() => page.dials.length > 0);
  assert.match(page.dials[0], new RegExp(token(HOME)));
});

test('the mark of a PC paired again since never clears it, though the app hands its cookies back (iOS)', async (t) => {
  const page = await openPage(t, { deviceId: HOME, forgotten: [HOME], appKeepsCookies: true });
  await settle(() => page.requests.some(({ path }) => path === '/claim'));
  const { saveDurablePairing } = await import('./remote-pairing-durable.ts');
  const keys = remotePairingKeys(ORIGIN, HOME);
  const again = { ...pairing(HOME), token: 'c'.repeat(64) };
  localStorage.setItem(keys.token, again.token);
  await saveDurablePairing(keys.token, again);
  localStorage.removeItem('mixdog.savedPcs');

  page.forget(OFFICE);
  (await import('./remote-forgotten-pcs.ts')).clearForgottenPcs();
  assert.deepEqual([page.held(OFFICE), await page.durableLeft(OFFICE)], [null, undefined]);
  assert.deepEqual([page.held(HOME), await page.durable(HOME)], [again.token, again.token]);
});
