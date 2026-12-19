import assert from 'node:assert/strict';
import test from 'node:test';

import { VirtualConsole } from 'jsdom';

import { RELAY_DEVICE_KEYS } from '../shared/remote-device-keys.ts';
import { sealRelayE2EEPairingMaterial } from '../shared/remote-e2ee.ts';
import { fakeIndexedDB as namedIndexedDB } from './test-support/fake-indexeddb.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const until = async (check, ms = 8000) => {
  const end = performance.now() + ms;
  while (!check()) {
    if (performance.now() > end) throw new Error('timed out');
    await new Promise((done) => setTimeout(done, 20));
  }
};

const MATERIAL = { version: 1, serverPublicKey: 'A'.repeat(87), pairingSecret: 'B'.repeat(43) };
const TOKEN = 'a'.repeat(64);

/** IndexedDB as far as remote-pairing-durable.ts uses it: every request and
 *  transaction settles on a later task, like the real one, and a transaction
 *  completes once all its requests (those queued from a success included) ran;
 *  a failing write fails it. */
function fakeIndexedDB({ failWrites = false } = {}) {
  const data = new Map();
  // Which writes fail; a test flips them mid-run.
  const faults = { put: failWrites, delete: failWrites };
  const later = (fn) => setTimeout(fn, 0);
  const transaction = () => {
    const tx = {};
    let pending = 0;
    let ended = false;
    const finish = (request, apply) => {
      pending += 1;
      later(() => {
        if (ended) return;
        if (apply.write && faults[apply.write]) {
          ended = true;
          tx.error = new Error('QuotaExceededError');
          tx.onerror?.();
          return;
        }
        request.result = apply();
        request.onsuccess?.();
        pending -= 1;
        later(() => {
          if (ended || pending !== 0) return;
          ended = true;
          tx.oncomplete?.();
        });
      });
      return request;
    };
    tx.objectStore = () => ({
      put: (value, key) =>
        finish(
          {},
          Object.assign(
            () => {
              data.set(key, structuredClone(value));
              return key;
            },
            { write: 'put' }
          )
        ),
      get: (key) => finish({}, () => structuredClone(data.get(key))),
      delete: (key) =>
        finish(
          {},
          Object.assign(() => void data.delete(key), { write: 'delete' })
        ),
    });
    return tx;
  };
  return {
    data,
    faults,
    open() {
      const request = {};
      later(() => {
        request.result = { createObjectStore() {}, transaction, close() {} };
        request.onupgradeneeded?.();
        request.onsuccess?.();
      });
      return request;
    },
  };
}

test('the durable copy round-trips and is gone once cleared', async () => {
  const { saveDurablePairing, loadDurablePairing, clearDurablePairing } = await import('./remote-pairing-durable.ts');
  const factory = fakeIndexedDB();
  const pairing = { token: TOKEN, e2eePublicKey: 'pub', e2eeSecret: 'secret', browserId: 'b1', server: 'https://r' };
  await saveDurablePairing('key', pairing, factory);
  assert.deepEqual(await loadDurablePairing('key', factory), pairing);
  assert.equal(await loadDurablePairing('other', factory), null);
  await clearDurablePairing('key', factory);
  assert.equal(await loadDurablePairing('key', factory), null);
  await assert.rejects(saveDurablePairing('key', pairing, fakeIndexedDB({ failWrites: true })));
});

/** The real pairing module over a minimal shim context, with device keys as this version ships them (`RELAY_DEVICE_KEYS`) unless
 *  `deviceKeys` turns them on (the code kept for the version that ships them). */
async function installPairing(
  t,
  { indexedDB, storage = {}, fetch, virtualConsole, deviceKeys = RELAY_DEVICE_KEYS } = {}
) {
  const dom = installTestDom(t, {
    jsdom: { url: 'https://relay.example/d/abc/', ...(virtualConsole ? { virtualConsole } : {}) },
    expose: ['localStorage', 'location', 'navigator', 'Event', 'CustomEvent'],
    globals: { ...(indexedDB ? { indexedDB } : {}), ...(fetch ? { fetch } : {}) },
  });
  for (const [key, value] of Object.entries(storage)) localStorage.setItem(key, value);
  const { remotePairingKeys } = await import('./remote-pairing-recovery.ts');
  const { installRemotePairing } = await import('./remote-shim-pairing.ts');
  const connects = [];
  const ctx = {
    deviceId: 'abc',
    pairingKeys: remotePairingKeys('https://relay.example', 'abc'),
    serverBase: 'https://relay.example',
    browserId: 'browser-1',
    deviceKeys,
    token: '',
    e2eePairing: null,
    clientRegistered: false,
    registrationInFlight: null,
    connectionReady: false,
    socket: null,
    retireConnection: null,
    reconnectTimer: null,
    approvalVerificationInFlight: false,
    rosterCache: { clear() {} },
    visualizePages: { clear() {} },
    viewBaselines: { clear() {} },
    resetDeltaState() {},
    phone: { recycle() {} },
    connect: () => {
      connects.push(Date.now());
      return new Promise(() => {});
    },
  };
  installRemotePairing(ctx);
  return { ctx, connects, window: dom.window };
}

test('an approval is stored only with its durable copy, and boot restores from that copy', async (t) => {
  const factory = fakeIndexedDB();
  const { ctx } = await installPairing(t, { indexedDB: factory });
  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), true);
  assert.equal(factory.data.get(ctx.pairingKeys.token).token, TOKEN);

  // The OS trimmed localStorage; IndexedDB survived.
  localStorage.clear();
  ctx.token = '';
  ctx.e2eePairing = null;
  ctx.browserId = 'fresh';
  await ctx.restoreDurablePairing();
  assert.equal(ctx.token, TOKEN);
  assert.deepEqual(ctx.e2eePairing, MATERIAL);
  assert.equal(ctx.browserId, 'browser-1');
  assert.equal(localStorage.getItem(ctx.pairingKeys.token), TOKEN, 'localStorage is refilled');

  // A refused credential is wiped from both copies.
  ctx.resetApprovalAndAsk('gone');
  await until(() => !factory.data.has(ctx.pairingKeys.token));
  document.getElementById('mixdog-remote-pairing')?.remove();
});

test('unpairing a PC retires its secure-desktop controller key and keeps the others', async (t) => {
  const pairingDb = fakeIndexedDB();
  const keysDb = namedIndexedDB();
  const factory = { open: (name) => (name === 'mixdog-remote-screen-controller' ? keysDb : pairingDb).open(name) };
  const { ctx } = await installPairing(t, { indexedDB: factory });
  const { ensureControllerKey, loadControllerKey } = await import('./remote-screen-controller-key.ts');
  const { remotePairingKeys } = await import('./remote-pairing-recovery.ts');
  const otherPc = remotePairingKeys('https://relay.example', 'def').token;
  const kept = await ensureControllerKey(otherPc, factory);
  await ensureControllerKey(ctx.pairingKeys.token, factory);
  const stored = () => keysDb.databases.get('mixdog-remote-screen-controller').get('keys');
  assert.equal(stored().has(ctx.pairingKeys.token), true);

  ctx.resetApprovalAndAsk('gone');
  await until(() => !stored().has(ctx.pairingKeys.token));
  assert.equal(await loadControllerKey(ctx.pairingKeys.token, factory), null);
  assert.equal((await loadControllerKey(otherPc, factory)).publicKey, kept.publicKey);
  document.getElementById('mixdog-remote-pairing')?.remove();
});

test('once an approved connection is secure, the phone hands this pairing’s controller key to the PC over the E2EE RPC', async (t) => {
  const pairingDb = fakeIndexedDB();
  const keysDb = namedIndexedDB();
  const factory = { open: (name) => (name === 'mixdog-remote-screen-controller' ? keysDb : pairingDb).open(name) };
  const { ctx, window } = await installPairing(t, { indexedDB: factory });
  const { loadControllerKey } = await import('./remote-screen-controller-key.ts');
  const { REMOTE_CONTROLLER_KEY_METHOD } = await import('../shared/remote-controller-key.ts');
  const calls = [];
  ctx.invoke = async (method, params) => {
    calls.push([method, params]);
    return true;
  };
  const verified = ctx.verifyApprovedConnection();
  await new Promise((done) => setTimeout(done, 20));
  assert.deepEqual(calls, [], 'nothing is sent before the channel is secure');
  ctx.connectionReady = true;
  window.dispatchEvent(new window.Event('mixdog:remote-secure-channel-ready'));
  await verified;
  await until(() => calls.length === 1);
  const key = await loadControllerKey(ctx.pairingKeys.token, factory);
  assert.ok(key, 'the pairing’s key was made');
  assert.deepEqual(calls, [[REMOTE_CONTROLLER_KEY_METHOD, [key.publicKey]]], 'only its public half, once');
});

/** What the next boot holds: the credential createRemoteShimContext reads
 *  from localStorage, then the durable fallback remote-shim.ts runs when it
 *  is missing. */
async function reload(ctx) {
  const keys = ctx.pairingKeys;
  ctx.token = localStorage.getItem(keys.token) || '';
  const pub = localStorage.getItem(keys.e2eePublicKey) || '';
  const secret = localStorage.getItem(keys.e2eeSecret) || '';
  ctx.e2eePairing = pub && secret ? { version: 1, serverPublicKey: pub, pairingSecret: secret } : null;
  if (!ctx.token || !ctx.e2eePairing) await ctx.restoreDurablePairing();
  return { token: ctx.token, e2eePairing: ctx.e2eePairing };
}

test('an approval whose durable copy cannot be committed is refused and leaves nothing to adopt', async (t) => {
  const factory = fakeIndexedDB({ failWrites: true });
  const { ctx } = await installPairing(t, { indexedDB: factory });
  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), false);
  const keys = ctx.pairingKeys;
  for (const key of [keys.token, keys.e2eePublicKey, keys.e2eeSecret]) {
    assert.equal(localStorage.getItem(key), null, `${key} was never published`);
  }
  assert.equal(factory.data.size, 0);
  assert.deepEqual(await reload(ctx), { token: '', e2eePairing: null }, 'the next boot adopts nothing');
});

test('a revoked credential whose durable delete failed is never adopted again', async (t) => {
  const factory = fakeIndexedDB();
  const { ctx } = await installPairing(t, { indexedDB: factory });
  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), true);
  factory.faults.delete = true;
  ctx.resetApprovalAndAsk('gone');
  document.getElementById('mixdog-remote-pairing')?.remove();
  await new Promise((done) => setTimeout(done, 20));
  assert.equal(factory.data.get(ctx.pairingKeys.token)?.token, TOKEN, 'the delete did fail');

  assert.deepEqual(await reload(ctx), { token: '', e2eePairing: null }, 'the revoked copy is not adopted');
  assert.ok(factory.data.has(ctx.pairingKeys.token), 'the delete still fails');
  assert.deepEqual(await reload(ctx), { token: '', e2eePairing: null }, 'nor on any later boot');

  // Once a delete commits, the copy is gone and the flag with it.
  factory.faults.delete = false;
  await reload(ctx);
  assert.equal(factory.data.has(ctx.pairingKeys.token), false);
  assert.equal(localStorage.getItem(`${ctx.pairingKeys.token}.revoked`), null);

  // A new approval replaces the flagged copy and is restorable again.
  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), true);
  localStorage.clear();
  assert.equal((await reload(ctx)).token, TOKEN);
});

/** The device key the pairing's durable record holds. */
const stored = (factory, ctx) => factory.data.get(ctx.pairingKeys.token)?.deviceKey;

test('the device key lives in the pairing’s durable record: losing one store never leaves the pairing with another key', async (t) => {
  const factory = fakeIndexedDB();
  const { ctx } = await installPairing(t, { indexedDB: factory, deviceKeys: true });
  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), true);
  const key = await ctx.deviceKey();
  assert.ok(key, 'a key is made for the pairing');
  assert.equal(stored(factory, ctx).publicKey, key.publicKey, 'in the pairing’s own record');
  assert.equal(stored(factory, ctx).privateKey.extractable, false, 'its private half cannot be exported');
  assert.equal(factory.data.get(ctx.pairingKeys.token).token, TOKEN, 'beside the pairing it belongs to');
  assert.equal((await ctx.deviceKey()).publicKey, key.publicKey, 'and the same one after');

  // The OS trimmed localStorage: the pairing comes back from the record, and its key with it.
  localStorage.clear();
  assert.equal((await reload(ctx)).token, TOKEN);
  assert.equal(localStorage.getItem(ctx.pairingKeys.deviceKey), `${ctx.browserId} ${key.publicKey}`);
  assert.equal((await ctx.deviceKey()).publicKey, key.publicKey, 'the key the PC bound');

  // IndexedDB was lost and localStorage kept: the key is gone, so the pairing goes too, instead of signing with another key.
  factory.data.clear();
  await assert.rejects(ctx.deviceKey(), /lost its device key/);
  assert.equal(factory.data.size, 0, 'no other key was made');
  assert.equal(ctx.token, '');
  assert.equal(ctx.e2eePairing, null);
  assert.equal(localStorage.getItem(ctx.pairingKeys.token), null, 'the pairing is dropped with its key');
  assert.equal(localStorage.getItem(ctx.pairingKeys.deviceKey), null);
  assert.ok(document.getElementById('mixdog-remote-pairing'), 'the phone asks to be paired again');
  document.getElementById('mixdog-remote-pairing')?.remove();
});

test('a pairing whose record cannot hold the key presents none; one only localStorage holds gets a record with its key', async (t) => {
  const factory = fakeIndexedDB();
  const { ctx } = await installPairing(t, { indexedDB: factory, deviceKeys: true });
  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), true);
  factory.faults.put = true;
  assert.equal(await ctx.deviceKey(), null, 'no key it could lose');
  assert.equal(stored(factory, ctx), undefined);
  assert.equal(localStorage.getItem(ctx.pairingKeys.deviceKey), null, 'nor any sign one was made');
  factory.faults.put = false;
  const key = await ctx.deviceKey();
  assert.equal(stored(factory, ctx).publicKey, key.publicKey, 'a later attempt that can keep it makes it');

  // Paired before the durable record existed (or the record was lost before any key was made): localStorage alone.
  factory.data.clear();
  localStorage.removeItem(ctx.pairingKeys.deviceKey);
  factory.faults.put = true;
  assert.equal(await ctx.deviceKey(), null, 'no record can be written: the pairing stays unbound');
  assert.equal(ctx.token, TOKEN, 'and is kept');
  factory.faults.put = false;
  const recorded = await ctx.deviceKey();
  const record = factory.data.get(ctx.pairingKeys.token);
  assert.equal(record.deviceKey.publicKey, recorded.publicKey);
  assert.deepEqual(
    [record.token, record.e2eePublicKey, record.e2eeSecret, record.browserId],
    [TOKEN, MATERIAL.serverPublicKey, MATERIAL.pairingSecret, ctx.browserId],
    'the record holds the pairing the key belongs to'
  );
});

test('once its PC offered device keys the pairing remembers it in its durable record, and a new approval starts without that', async (t) => {
  const factory = fakeIndexedDB();
  const { ctx } = await installPairing(t, { indexedDB: factory, deviceKeys: true });
  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), true);
  assert.equal(await ctx.deviceKeysOffered(), false, 'not offered yet');
  await ctx.deviceKey();
  assert.equal(await ctx.deviceKeysOffered(), true, 'the offer that made the key');
  localStorage.clear();
  assert.equal(await ctx.deviceKeysOffered(), true, 'kept with the pairing, not in localStorage');

  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), true);
  assert.equal(await ctx.deviceKeysOffered(), false, 'a new approval has seen no offer');
});

test('a pairing reset removes the pairing and its device key together, and a new approval starts without one', async (t) => {
  const factory = fakeIndexedDB();
  const { ctx } = await installPairing(t, { indexedDB: factory, deviceKeys: true });
  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), true);
  const key = await ctx.deviceKey();
  ctx.resetApprovalAndAsk('gone');
  await until(() => !factory.data.has(ctx.pairingKeys.token));
  assert.equal(localStorage.getItem(ctx.pairingKeys.deviceKey), null);
  document.getElementById('mixdog-remote-pairing')?.remove();

  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), true);
  assert.equal(stored(factory, ctx), undefined, 'the new pairing holds no key yet');
  assert.equal(localStorage.getItem(ctx.pairingKeys.deviceKey), null);
  assert.notEqual((await ctx.deviceKey()).publicKey, key.publicKey, 'it makes its own');
});

/** A relay that files one claim (`c1`) and approves it with `secret`, sealed to the claim's key for the id it named (`named`: false,
 *  as a PC with device keys off seals it, with neither). */
function approvingRelay(secret, { named = true } = {}) {
  const claims = [];
  const fetch = async (url, init = {}) => {
    const path = new URL(String(url), 'https://relay.example').pathname;
    const reply = (body, status = 200) => new Response(JSON.stringify(body), { status });
    if (path === '/claim' && init.method === 'POST') {
      claims.push(JSON.parse(init.body));
      return reply({ claimId: 'c1' }, 202);
    }
    if (path === '/claim/c1') {
      const { publicKey, clientId } = claims.at(-1);
      const sealed = await sealRelayE2EEPairingMaterial(MATERIAL, publicKey, named ? clientId : undefined, secret);
      return reply({ status: 'approved', token: TOKEN, sealed });
    }
    return reply({}, 404);
  };
  return { claims, fetch };
}

test('an approval is kept with the device key it was claimed with and its secret, which the key is then presented with', async (t) => {
  const factory = fakeIndexedDB();
  const secret = 'S'.repeat(43);
  const relay = approvingRelay(secret);
  const { ctx } = await installPairing(t, { indexedDB: factory, fetch: relay.fetch, deviceKeys: true });
  ctx.showPairingScreen('', true);
  // Adopted: the durable record committed, then the pairing was taken into the page.
  await until(() => ctx.token === TOKEN && ctx.e2eePairing);
  const record = factory.data.get(ctx.pairingKeys.token);
  const { relayDeviceKeyId } = await import('../shared/remote-e2ee.ts');
  assert.equal(
    await relayDeviceKeyId(record.deviceKey.publicKey),
    relay.claims[0].clientId,
    'the key whose id was claimed'
  );
  assert.equal(record.approval, secret, 'and the approval secret, in the same record');
  const key = await ctx.deviceKey();
  assert.deepEqual([key.publicKey, key.approval], [record.deviceKey.publicKey, secret], 'presented together');
});

test('a claim never writes over a pairing its durable record still holds; the page takes that pairing back instead', async (t) => {
  const { claimDurableDeviceKey, saveDurablePairing, loadDurablePairing, DurablePairingHeldError } = await import(
    './remote-pairing-durable.ts'
  );
  const held = fakeIndexedDB();
  const pairing = { token: TOKEN, e2eePublicKey: 'pub', e2eeSecret: 'secret', browserId: 'b1', server: 'https://r' };
  await saveDurablePairing('key', pairing, held);
  for (const renew of [false, true]) {
    await assert.rejects(claimDurableDeviceKey('key', renew, false, held), DurablePairingHeldError);
    assert.deepEqual(await loadDurablePairing('key', held), pairing, 'the pairing is kept');
  }
  const key = await claimDurableDeviceKey('key', false, true, held);
  assert.equal(held.data.get('key').token, undefined, 'a pairing this container dropped gives way');
  assert.equal(
    (await claimDurableDeviceKey('key', false, false, held)).publicKey,
    key.publicKey,
    'and the claim keeps its key'
  );

  // A browser tab paired directly (not installed) lost its localStorage, the direct-browser mark with the pairing; IndexedDB still
  // holds the pairing.
  const { isInstalledMobileWebAppSurface, markDirectBrowserSurface } = await import('./mobile-surface.ts');
  const factory = fakeIndexedDB();
  const relay = approvingRelay('S'.repeat(43));
  const navigations = [];
  const virtualConsole = new VirtualConsole();
  virtualConsole.on('jsdomError', (error) => navigations.push(error.message));
  const { ctx } = await installPairing(t, { indexedDB: factory, fetch: relay.fetch, virtualConsole, deviceKeys: true });
  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), true);
  markDirectBrowserSurface();
  assert.equal(isInstalledMobileWebAppSurface(), true, 'a tab paired directly runs as the app');
  const before = structuredClone(factory.data.get(ctx.pairingKeys.token));
  localStorage.clear();
  ctx.token = '';
  ctx.e2eePairing = null;
  assert.equal(isInstalledMobileWebAppSurface(), false, 'its mark went with localStorage');
  ctx.showPairingScreen('', true);
  await until(() => navigations.some((message) => /navigation/iu.test(message)));
  assert.deepEqual(relay.claims, [], 'no claim is filed');
  assert.deepEqual(factory.data.get(ctx.pairingKeys.token), before, 'the record is as it was');
  assert.equal(localStorage.getItem(ctx.pairingKeys.token), TOKEN, 'the pairing is back, and the page reloads with it');

  assert.equal(isInstalledMobileWebAppSurface(), true, 'the tab is marked as paired directly again');

  // The next boot, run as the page runs it (`installPhoneShim`: a shim context read from storage, then `begin` and the phone's
  // start): it dials the PC with the pairing it took back instead of showing the pairing screen again.
  document.getElementById('mixdog-remote-pairing')?.remove();
  const sockets = await nextBoot(t);
  assert.equal(document.getElementById('mixdog-remote-pairing'), null, 'no pairing screen');
  assert.ok(
    sockets.some((url) => url.startsWith('wss://relay.example/ws?') && url.includes(`token=${TOKEN}`)),
    `dialed with the pairing: ${sockets}`
  );
});

test('a browser tab whose storage cannot take the direct-browser mark again stays on the pairing screen, not reloading without end', async (t) => {
  const factory = fakeIndexedDB();
  const relay = approvingRelay('S'.repeat(43));
  const navigations = [];
  const virtualConsole = new VirtualConsole();
  virtualConsole.on('jsdomError', (error) => navigations.push(error.message));
  const { ctx } = await installPairing(t, { indexedDB: factory, fetch: relay.fetch, virtualConsole, deviceKeys: true });
  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), true);
  localStorage.clear();
  ctx.token = '';
  ctx.e2eePairing = null;
  const storage = Object.getPrototypeOf(localStorage);
  const setItem = storage.setItem;
  storage.setItem = function (key, value) {
    if (key === 'mixdog.directBrowser') throw new DOMException('The quota has been exceeded.', 'QuotaExceededError');
    return setItem.call(this, key, value);
  };
  t.after(() => {
    storage.setItem = setItem;
  });
  ctx.showPairingScreen('', true);
  await until(() =>
    /Could not verify the connection/u.test(document.getElementById('mixdog-remote-pairing')?.textContent ?? '')
  );
  assert.deepEqual(
    navigations.filter((message) => /navigation/iu.test(message)),
    [],
    'no reload'
  );
  assert.deepEqual(relay.claims, [], 'no claim is filed');
  assert.equal(localStorage.getItem(ctx.pairingKeys.token), TOKEN, 'the pairing is back in storage all the same');
  document.getElementById('mixdog-remote-pairing')?.remove();
});

/** The next page load's boot, run for real on this page's storage (`installPhoneShim`), the page visible: the URLs of the
 *  sockets its phone opens once it dialed, or once the pairing screen shows instead. */
async function nextBoot(t) {
  const sockets = [];
  const saved = { WebSocket: globalThis.WebSocket, fetch: globalThis.fetch };
  globalThis.WebSocket = class {
    constructor(url) {
      sockets.push(String(url));
      this.readyState = 0;
    }
    send() {}
    close() {}
    addEventListener() {}
    removeEventListener() {}
  };
  globalThis.fetch = async (url) =>
    new Response('{}', { status: new URL(String(url)).pathname === '/client/register' ? 200 : 404 });
  const page = { document, window };
  Object.defineProperty(page.document, 'visibilityState', { configurable: true, get: () => 'visible' });
  t.after(() => {
    Object.assign(globalThis, saved);
    delete page.document.visibilityState;
    delete page.window.mixdogDesktop;
  });
  const { installPhoneShim } = await import('./remote-shim-boot.ts');
  installPhoneShim([]);
  await until(() => sockets.length > 0 || document.getElementById('mixdog-remote-pairing'));
  return sockets;
}

test('a pairing a 1.5.5 page made again while its PC was rolled back is kept on the update, with a device key of its own', async (t) => {
  const factory = fakeIndexedDB();
  const { ctx } = await installPairing(t, { indexedDB: factory, deviceKeys: true });
  assert.equal(await ctx.adoptApproval(TOKEN, MATERIAL), true);
  const first = await ctx.deviceKey();
  const keys = ctx.pairingKeys;
  assert.ok(localStorage.getItem(keys.deviceKey), 'localStorage says a key was made for this pairing');

  // Rolled back, the PC serves the 1.5.5 page, which pairs this container again under a new id, written as that page writes an
  // approval (`persistApproval` at v1.5.5): a record without a key, and localStorage with the sign of the old key left as it was.
  const { saveDurablePairing } = await import('./remote-pairing-durable.ts');
  const again = {
    token: 'b'.repeat(64),
    e2eePublicKey: MATERIAL.serverPublicKey,
    e2eeSecret: MATERIAL.pairingSecret,
    browserId: 'browser-2',
    server: 'https://relay.example',
  };
  await saveDurablePairing(keys.token, again, factory);
  localStorage.setItem(keys.server, again.server);
  localStorage.setItem(keys.token, again.token);
  localStorage.setItem(keys.e2eePublicKey, again.e2eePublicKey);
  localStorage.setItem(keys.e2eeSecret, again.e2eeSecret);
  localStorage.setItem(keys.browserId, again.browserId);

  // Updated again: the page boots with that pairing.
  ctx.browserId = again.browserId;
  assert.equal((await reload(ctx)).token, again.token);
  const own = await ctx.deviceKey();
  assert.ok(own && own.publicKey !== first.publicKey, 'a key of its own, not the verdict that its key was lost');
  assert.equal(ctx.token, again.token, 'the pairing is kept');
  assert.equal(factory.data.get(keys.token).token, again.token, 'and so is its record');
  assert.equal(factory.data.get(keys.token).deviceKey.publicKey, own.publicKey, 'which holds the new key');
  assert.equal(document.getElementById('mixdog-remote-pairing'), null, 'the phone is not asked to pair again');
});

/** A pairing record a dev build with device keys on left: the pairing, its device key and the mark that its PC offered them. */
async function devBuildRecord(factory, key, browserId) {
  const { ensureDurableDeviceKey, loadDurablePairing } = await import('./remote-pairing-durable.ts');
  const pairing = {
    token: TOKEN,
    e2eePublicKey: MATERIAL.serverPublicKey,
    e2eeSecret: MATERIAL.pairingSecret,
    browserId,
    server: 'https://relay.example',
  };
  const made = await ensureDurableDeviceKey(key, pairing, '', factory);
  assert.equal((await loadDurablePairing(key, factory)).deviceKeysOffered, true);
  return made.key;
}

test('with device keys off a page claims under its own id as 1.5.5 did, and its approval holds no key and leaves no key mark', async (t) => {
  const factory = fakeIndexedDB();
  const relay = approvingRelay(undefined, { named: false });
  const { ctx } = await installPairing(t, { indexedDB: factory, fetch: relay.fetch });
  ctx.showPairingScreen('', true);
  await until(() => ctx.token === TOKEN && ctx.e2eePairing);
  assert.deepEqual(
    relay.claims.map((claim) => claim.clientId),
    ['browser-1'],
    'the container’s own id, not a device key’s'
  );
  const record = factory.data.get(ctx.pairingKeys.token);
  assert.deepEqual(
    Object.keys(record).sort(),
    ['browserId', 'e2eePublicKey', 'e2eeSecret', 'server', 'token'],
    'the record 1.5.5 writes: no key, no offer mark, no approval secret'
  );
  assert.equal(localStorage.getItem(ctx.pairingKeys.deviceKey), null, 'no key mark');
  assert.equal(await ctx.deviceKey(), null, 'no key is made for it');
  assert.equal(await ctx.deviceKeysOffered(), false);
  assert.equal(factory.data.get(ctx.pairingKeys.token).deviceKey, undefined, 'nor written after');
  document.getElementById('mixdog-remote-pairing')?.remove();
});

// The durable record's key is still parsed with the pairing (`remote-pairing-durable.ts` `readPairing`); with device keys off nothing
// takes it from there.
test('with device keys off what a dev build left (a key in the pairing record, its offer mark, a key mark) is never presented, consulted or rewritten', async (t) => {
  const factory = fakeIndexedDB();
  const { ctx } = await installPairing(t, { indexedDB: factory });
  const keys = ctx.pairingKeys;
  const key = await devBuildRecord(factory, keys.token, ctx.browserId);
  const mark = `${ctx.browserId} ${key.publicKey}`;
  localStorage.setItem(keys.deviceKey, mark);
  const before = structuredClone(factory.data.get(keys.token));

  // The OS trimmed localStorage but the key mark; the pairing comes back from the record as 1.5.5 restores it.
  for (const name of [keys.token, keys.e2eePublicKey, keys.e2eeSecret]) localStorage.removeItem(name);
  assert.equal((await reload(ctx)).token, TOKEN);
  assert.equal(localStorage.getItem(keys.deviceKey), mark, 'the key mark is left as it was');
  assert.equal(await ctx.deviceKey(), null, 'the key is not presented');
  assert.equal(await ctx.deviceKeysOffered(), false, 'the offer mark is not read');
  assert.deepEqual(factory.data.get(keys.token), before, 'the record is as it was');

  // Losing the record with the key mark kept is no lost key: the pairing stays.
  factory.data.clear();
  assert.equal(await ctx.deviceKey(), null);
  assert.equal(ctx.token, TOKEN, 'the pairing is kept');
  assert.equal(document.getElementById('mixdog-remote-pairing'), null, 'and not asked to pair again');
});

test('a fresh approval is verified by the secure channel and redials until it comes up', async (t) => {
  const { ctx, connects, window } = await installPairing(t, { indexedDB: fakeIndexedDB() });
  const { APPROVED_CONNECTION_ATTEMPT_MS } = await import('./remote-shim-pairing.ts');
  const deadlines = [];
  const realSetTimeout = window.setTimeout;
  window.setTimeout = (fn, ms) => {
    if (ms === APPROVED_CONNECTION_ATTEMPT_MS) {
      deadlines.push(fn);
      return 424242;
    }
    return realSetTimeout(fn, ms);
  };
  t.after(() => {
    window.setTimeout = realSetTimeout;
  });
  let retired = 0;
  ctx.phone.recycle = () => {
    retired += 1;
  };
  let settled = null;
  const verified = ctx.verifyApprovedConnection().then(
    () => (settled = 'ok'),
    (error) => (settled = error)
  );
  assert.equal(connects.length, 1);
  assert.equal(ctx.approvalVerificationInFlight, true);
  // Two attempts that never become secure: no failure, just a redial each.
  for (let attempt = 1; attempt <= 2; attempt += 1) {
    await until(() => deadlines.length === attempt);
    deadlines[attempt - 1]();
    await new Promise((done) => setTimeout(done, 0));
    assert.equal(settled, null, 'a slow connection is never a failure');
    assert.equal(retired, attempt, 'the stuck attempt is dropped for the reconnect loop');
  }
  // The secure channel — not the view sync — completes the approval.
  await until(() => deadlines.length === 3);
  window.dispatchEvent(new window.Event('mixdog:remote-secure-channel-ready'));
  await verified;
  assert.equal(settled, 'ok');
  assert.equal(ctx.approvalVerificationInFlight, false);
});

test('a boot whose saved sign-in vanished asks the user instead of filing a claim', async () => {
  const { remoteBootApproval } = await import('./remote-pairing-recovery.ts');
  const boot = (overrides) =>
    remoteBootApproval({
      installed: true,
      token: TOKEN,
      hasE2eePairing: true,
      browserIdStored: true,
      claimPending: false,
      ...overrides,
    });
  assert.equal(boot({}), 'dial');
  assert.equal(boot({ installed: false }), 'not-installed');
  assert.equal(boot({ token: '' }), 'lost');
  assert.equal(boot({ token: '', claimPending: true }), 'no-token', 'a pending request resumes');
  assert.equal(boot({ token: '', browserIdStored: false }), 'no-token', 'a first launch pairs as before');
  assert.equal(boot({ hasE2eePairing: false }), 'no-key');
});

/** The approval loop against a fake relay; `poll` answers each claim poll. */
async function runApproval(t, poll, { support, deviceId = 'abc', installed = false, quickPoll = false } = {}) {
  const claims = [];
  const supportCalls = [];
  const fetchCalls = [];
  const navigations = [];
  const virtualConsole = new VirtualConsole();
  // jsdom cannot navigate: an attempted move to another path is reported here.
  virtualConsole.on('jsdomError', (error) => navigations.push(error.message));
  let publicKey = '';
  const reply = (body, status = 200) => Promise.resolve(new Response(JSON.stringify(body), { status }));
  const approved = async () => ({
    status: 'approved',
    token: TOKEN,
    sealed: await sealRelayE2EEPairingMaterial(MATERIAL, publicKey),
  });
  const fakeFetch = async (url, init = {}) => {
    const path = new URL(String(url), 'https://relay.example').pathname;
    fetchCalls.push(path);
    if (path === '/pair-code/support') {
      supportCalls.push(path);
      return support(init);
    }
    if (path === '/claim' && init.method === 'POST') {
      publicKey = JSON.parse(init.body).publicKey;
      claims.push(publicKey);
      return reply({ claimId: `c${claims.length}` }, 202);
    }
    return reply(await poll(path, approved));
  };
  const { document, window } = installTestDom(t, {
    jsdom: { url: 'https://relay.example/d/abc/', virtualConsole },
    expose: ['localStorage', 'location', 'navigator'],
    globals: { fetch: fakeFetch },
  });
  if (installed) window.localStorage.setItem('mixdog.directBrowser', '1');
  if (quickPoll) {
    // The screen's two-second poll interval is not what the test checks (the answers, the re-claim, the deadline are): it ticks at once.
    const realSetTimeout = window.setTimeout;
    window.setTimeout = (fn, ms, ...rest) => realSetTimeout(fn, ms === 2_000 ? 0 : ms, ...rest);
    t.after(() => {
      window.setTimeout = realSetTimeout;
    });
  }
  const { createRemotePairingScreen } = await import('./remote-pairing-screen.ts');
  let accepted = 0;
  createRemotePairingScreen({
    deviceId,
    claimStorageKey: 'claim',
    serverBase: () => 'https://relay.example',
    clientId: () => 'client',
    acceptApproval: async () => {
      accepted += 1;
      return true;
    },
    verifyConnection: () => Promise.resolve(),
  })('', true);
  t.after(() => document.getElementById('mixdog-remote-pairing')?.remove());
  return { claims, accepted: () => accepted, document, supportCalls, fetchCalls, navigations };
}

const pending = async () => ({ status: 'pending' });

for (const [name, answer] of [
  ['429', () => Promise.resolve(new Response('{}', { status: 429, headers: { 'Retry-After': '1' } }))],
  ['404', () => Promise.resolve(new Response('{}', { status: 404 }))],
  ['a probe that never answers', () => new Promise(() => undefined)],
  ['a network error', () => Promise.reject(new TypeError('Failed to fetch'))],
]) {
  test(`a browser tab asks its PC directly and never probes support (${name})`, async (t) => {
    const run = await runApproval(t, pending, { support: answer });
    await until(() => run.claims.length === 1);
    await until(() => run.document.querySelector('.mxp-title')?.textContent === 'Allow it on your PC');
    assert.equal(run.document.querySelector('.mxp-step'), null, 'no install steps');
    assert.deepEqual(
      [...run.document.querySelectorAll('.mxp-actions button')].map((b) => b.dataset.role),
      ['cancel']
    );
    assert.deepEqual(run.supportCalls, [], 'the support endpoint is not called');
    assert.deepEqual(run.navigations, []);
  });
}

test('a browser tab with no deviceId goes to the code entry page and paints nothing', async (t) => {
  const run = await runApproval(t, pending, { deviceId: '' });
  await until(() => run.navigations.some((message) => /navigation/iu.test(message)));
  assert.equal(run.document.getElementById('mixdog-remote-pairing'), null);
  assert.deepEqual(run.fetchCalls, [], 'nothing is asked of the relay');
});

test('an installed surface still asks directly, and without a deviceId still reports instead of navigating', async (t) => {
  const asking = await runApproval(t, pending, { installed: true });
  await until(() => asking.claims.length === 1);
  assert.equal(asking.document.querySelector('.mxp-title').textContent, 'Allow it on your PC');
  assert.deepEqual(asking.supportCalls, []);
  const empty = await runApproval(t, pending, { installed: true, deviceId: '' });
  await until(() => empty.document.querySelector('.mxp-title')?.textContent === 'Connection failed');
  assert.deepEqual(empty.navigations, []);
  assert.deepEqual(empty.fetchCalls, []);
});

test('a claim the relay no longer knows is filed again on its own', async (t) => {
  const run = await runApproval(
    t,
    async (path, approved) => (path === '/claim/c1' ? { status: 'unknown' } : approved()),
    { quickPoll: true }
  );
  await until(() => run.accepted() === 1);
  assert.equal(run.claims.length, 2, 'one automatic re-claim');
  assert.equal(run.claims[0], run.claims[1], 'with the same key');
});

test('a page that thaws past the poll deadline still polls once more', async (t) => {
  const realNow = Date.now;
  let skew = 0;
  Date.now = () => realNow() + skew;
  t.after(() => {
    Date.now = realNow;
  });
  let polls = 0;
  const run = await runApproval(
    t,
    async (_path, approved) => {
      polls += 1;
      if (polls === 1) {
        // Frozen in the background for longer than the whole wait.
        skew += 301_000;
        return { status: 'pending' };
      }
      return approved();
    },
    { quickPoll: true }
  );
  await until(() => run.accepted() === 1);
  assert.equal(polls, 2);
  assert.notEqual(run.document.querySelector('.mxp-title')?.textContent, 'Request expired');
});

test('wsUrl advertises offline hold support next to the pairing token', async (t) => {
  const { ctx } = await installPairing(t);
  ctx.token = TOKEN;
  assert.equal(ctx.wsUrl(), `wss://relay.example/ws?token=${encodeURIComponent(TOKEN)}&hold=1`);
  ctx.serverBase = '';
  assert.equal(ctx.wsUrl(), `wss://relay.example/ws?token=${encodeURIComponent(TOKEN)}&hold=1`);
});
