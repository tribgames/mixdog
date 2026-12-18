// The page's lifecycle link while the first connection is still being dialed (phone-boot.ts `link`): the post-approval recovery
// (remote-shim-pairing.ts `verifyApprovedConnection`, `ctx.phone.recycle()`) wakes the dial through it.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import {
  acceptRelayE2EEClientHello,
  createRelayE2EEChallenge,
  generateRelayE2EEServerIdentity,
  relayE2EEPairingMaterial,
  type RelayE2EEChannel,
} from '../../desktop/src/shared/remote-e2ee.ts';
import {
  NATIVE_BACKGROUND_EVENT,
  NATIVE_FOREGROUND_EVENT,
  NATIVE_NETWORK_CHANGE_EVENT,
} from '../../desktop/src/shared/native-app.ts';
import {
  REMOTE_WAKE_EVENT,
  subscribeRemoteConnectionState,
} from '../../desktop/src/renderer/remote-connection-state.ts';
import {
  createConnectionTimeline,
  type ConnectionTimeline,
} from '../../desktop/src/renderer/remote-connection-timeline.ts';
import type { RemoteShimContext } from '../../desktop/src/renderer/remote-shim-state.ts';
import type { RelaySocket } from './relay-connector.ts';

const conformance = new URL('../../../packages/protocol-client/conformance/', import.meta.url);
const conformanceOptions = JSON.parse(readFileSync(new URL('options.json', conformance), 'utf8'));

type Listener = (event?: Event) => void;
const windowListeners = new Map<string, Set<Listener>>();
const documentListeners = new Map<string, Set<Listener>>();
const addListener = (map: Map<string, Set<Listener>>, type: string, fn: Listener): void => {
  let set = map.get(type);
  if (!set) {
    set = new Set();
    map.set(type, set);
  }
  set.add(fn);
};
const removeListener = (map: Map<string, Set<Listener>>, type: string, fn: Listener): void => {
  map.get(type)?.delete(fn);
};
const emit = (map: Map<string, Set<Listener>>, type: string): void => {
  const event = { type } as Event;
  for (const fn of [...(map.get(type) ?? [])]) fn(event);
};
const resetPage = (): void => {
  windowListeners.clear();
  documentListeners.clear();
  doc.visibilityState = 'visible';
  doc.documentElement.dataset = {};
  delete page.navigator;
  delete page.location;
  delete page.history;
  delete (page.window as Record<string, unknown>).mixdogNative;
};

const doc = {
  visibilityState: 'visible',
  addEventListener: (type: string, fn: Listener) => addListener(documentListeners, type, fn),
  removeEventListener: (type: string, fn: Listener) => removeListener(documentListeners, type, fn),
  documentElement: { dataset: {} as Record<string, string | undefined> },
  getElementById: () => null,
};
const page = globalThis as unknown as Record<string, unknown>;
page.window = {
  addEventListener: (type: string, fn: Listener) => addListener(windowListeners, type, fn),
  removeEventListener: (type: string, fn: Listener) => removeListener(windowListeners, type, fn),
  dispatchEvent: (event: { type: string }) => {
    emit(windowListeners, event.type);
    return true;
  },
  setTimeout: (...args: Parameters<typeof setTimeout>) => setTimeout(...args),
  clearTimeout: (...args: Parameters<typeof clearTimeout>) => clearTimeout(...args),
  Event: class {
    constructor(readonly type: string) {}
  },
};
page.document = doc;

/** A socket the relay refuses at once (the PC is offline): its dial ends before ready. */
const refusedSocket = (): RelaySocket => {
  const ws: RelaySocket = {
    binaryType: '',
    bufferedAmount: 0,
    onopen: null,
    onmessage: null,
    onclose: null,
    onerror: null,
    send: () => {},
    close: () => {},
  };
  queueMicrotask(() => ws.onclose!({ code: 4002, reason: 'offline' }));
  return ws;
};

type Identity = Awaited<ReturnType<typeof generateRelayE2EEServerIdentity>>;

function makeCtx(identity: Identity): RemoteShimContext {
  return {
    deviceId: 'dev',
    browserId: 'browser-1',
    serverBase: 'https://relay.invalid',
    currentToken: 'tok',
    token: 'tok',
    e2eePairing: relayE2EEPairingMaterial(identity),
    pairingKeys: { paired: 'paired' },
    everPaired: true,
    everConnected: false,
    pendingReconnectNotification: false,
    connectionReady: false,
    approvalVerificationInFlight: false,
    backgroundSuspended: false,
    mediaSid: null,
    peerBrowserWebrtc: 0,
    peerBrowserFit: null,
    restoredVisibleSessionIds: [],
    lastScreenSessionIds: [],
    limits: { resetLearnedCaps() {}, learnRoutingCaps() {} },
    waitForCredential: async () => undefined,
    ensureClientRegistration: async () => undefined,
    wsUrl: () => 'wss://relay.invalid/d/dev',
    deviceKey: async () => null,
    deviceKeysOffered: async () => false,
  } as unknown as RemoteShimContext;
}

/** A plain-relay socket whose far end answers E2EE, `initialize`, and `app/subscribe`, and counts cleartext pings. Its core
 *  can fall silent (`holdCore`) while the relay still answers pings, and its desktop leg can go and come back on the same socket
 *  (`park`, `rechallenge`). */
function readyRelaySocket(identity: Identity, options: { autoPong?: boolean; refuseVersion?: boolean; media?: boolean } = {}) {
  const challengeFor = () => ({ ...createRelayE2EEChallenge(), ...(options.media ? { mediaE2ee: 1 as const } : {}) });
  let server: RelayE2EEChannel | undefined;
  let challenge = challengeFor();
  let pings = 0;
  const closes: Array<[number, string]> = [];
  let inbound: Promise<void> = Promise.resolve();
  let coreHeld = false;
  const heldRequests: Array<{ id?: unknown; method?: string }> = [];
  const toPhone = async (value: unknown) => {
    ws.onmessage!({ data: await server!.encryptJson(value) });
  };
  const fromPhone = async (data: string | Uint8Array) => {
    if (!server) {
      server = await acceptRelayE2EEClientHello(identity, challenge, JSON.parse(String(data)));
      await toPhone({ type: 'e2ee-ready', version: 1, ...server.handshakeConfirmation() });
      return;
    }
    const msg = (await server.decryptJson(JSON.parse(String(data)))) as { id?: unknown; method?: string };
    if (msg.method) {
      methods.push(msg.method);
      for (const waiter of askers.filter((w) => w.method === msg.method)) {
        askers.splice(askers.indexOf(waiter), 1);
        waiter.resolve();
      }
    }
    if (coreHeld) heldRequests.push(msg);
    else await answer(msg);
  };
  const methods: string[] = [];
  const askers: Array<{ method: string; resolve(): void }> = [];
  const answer = async (msg: { id?: unknown; method?: string }) => {
    if (msg.method === 'initialize' && options.refuseVersion) {
      await toPhone({
        id: msg.id,
        error: {
          code: -32600,
          message: 'Version refused',
          data: {
            reason: 'clientOutdated',
            clientVersion: conformanceOptions.clientInfo.version,
            serverVersion: '99.0.0',
          },
        },
      });
    } else if (msg.method === 'initialize') {
      await toPhone({ id: msg.id, result: conformanceOptions.initializeResult });
    } else if (msg.method === 'app/subscribe') {
      await toPhone({
        id: msg.id,
        result: { subscription: { id: 'app-sub', mode: 'resume', epoch: 'e1', startSeq: 1 } },
      });
    } else if (msg.method === 'feed/heads') {
      await toPhone({
        id: msg.id,
        result: { feedIds: ['app'], positions: [{ epoch: 'e1', seq: 0 }] },
      });
    } else if (msg.id !== undefined && msg.method !== 'initialized') {
      await toPhone({ id: msg.id, result: {} });
    }
  };
  const ws: RelaySocket = {
    binaryType: '',
    bufferedAmount: 0,
    onopen: null,
    onmessage: null,
    onclose: null,
    onerror: null,
    send: (data) => {
      if (data === '{"ping":1}') {
        pings += 1;
        if (options.autoPong) ws.onmessage!({ data: JSON.stringify({ pong: 1 }) });
        return;
      }
      inbound = inbound.then(() => fromPhone(data));
    },
    close: (code = 1000, reason = '') => {
      closes.push([code, reason]);
    },
  };
  return {
    ws,
    closes,
    /** Every request and notification the core was sent on this socket, by method. */
    methods,
    /** Resolves once the core is sent `method` on this socket (held or not); fails the test if it is not within 2 s. */
    asked: (method: string) =>
      new Promise<void>((resolve, reject) => {
        if (methods.includes(method)) return resolve();
        const timer = setTimeout(() => reject(new Error(`${method} was never asked`)), 2_000);
        askers.push({
          method,
          resolve: () => {
            clearTimeout(timer);
            resolve();
          },
        });
      }),
    start: () =>
      queueMicrotask(() => {
        ws.onopen?.();
        ws.onmessage!({ data: JSON.stringify(challenge) });
      }),
    get pings() {
      return pings;
    },
    sendPong: () => ws.onmessage!({ data: JSON.stringify({ pong: 1 }) }),
    holdCore: () => {
      coreHeld = true;
    },
    releaseCore: () => {
      coreHeld = false;
      inbound = inbound.then(async () => {
        for (const msg of heldRequests.splice(0)) await answer(msg);
      });
    },
    park: () => ws.onmessage!({ data: '{"resync":"desktop-gone"}' }),
    rechallenge: () => {
      server = undefined;
      challenge = challengeFor();
      ws.onmessage!({ data: JSON.stringify(challenge) });
    },
  };
}

test('before the first connection the boot hands out the link being dialed, and its wake cuts the redial wait', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  let dials = 0;
  const dialed: Array<{ n: number; resolve(): void }> = [];
  const dial = (n: number) => new Promise<void>((resolve) => (dials >= n ? resolve() : dialed.push({ n, resolve })));
  const boot = bootPhone(makeCtx(identity), {
    version: '1.0.0',
    createSocket: () => {
      dials += 1;
      for (const waiter of dialed.filter((w) => w.n <= dials)) {
        dialed.splice(dialed.indexOf(waiter), 1);
        waiter.resolve();
      }
      return refusedSocket();
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  void boot.start().catch(() => undefined);
  const data = doc.documentElement.dataset;
  try {
    // The first redial of an outage leaves at once; the one after it waits out a backoff of hundreds of ms.
    await dial(2);
    assert.ok(boot.link, 'the link of the dial in progress');
    await new Promise((r) => setTimeout(r, 5));
    // The page's connection line counts down to that redial.
    assert.ok(Number(data.mixdogRemoteRedialAt) > Date.now(), 'the next redial time is published');
    boot.link.wake();
    await dial(3);
    assert.equal(data.mixdogRemoteRedialAt, undefined, 'a dial under way has no countdown');
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('online, REMOTE_WAKE_EVENT, and post-hidden wake recycle a stuck dial immediately while plain focus does not', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<{ ws: RelaySocket; closes: unknown[][] }> = [];
  const dialed: Array<{ n: number; resolve(): void }> = [];
  const dial = (n: number) =>
    new Promise<void>((resolve) => (sockets.length >= n ? resolve() : dialed.push({ n, resolve })));
  const boot = bootPhone(makeCtx(identity), {
    version: '1.0.0',
    createSocket: () => {
      const closes: unknown[][] = [];
      const ws: RelaySocket = {
        binaryType: '',
        bufferedAmount: 0,
        onopen: null,
        onmessage: null,
        onclose: null,
        onerror: null,
        send: () => {},
        close: (...args: unknown[]) => void closes.push(args),
      };
      sockets.push({ ws, closes });
      for (const waiter of dialed.filter((w) => w.n <= sockets.length)) {
        dialed.splice(dialed.indexOf(waiter), 1);
        waiter.resolve();
      }
      return ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  void boot.start().catch(() => undefined);
  try {
    await dial(1);
    emit(windowListeners, 'focus');
    emit(windowListeners, 'pageshow');
    assert.deepEqual(sockets[0].closes, [], 'ordinary focus/pageshow does not interrupt a healthy first dial');
    assert.equal(sockets.length, 1);

    emit(windowListeners, 'online');
    assert.deepEqual(sockets[0].closes, [[4000, 'wake dial restarted']]);
    await dial(2);

    emit(windowListeners, REMOTE_WAKE_EVENT);
    assert.deepEqual(sockets[1].closes, [[4000, 'wake dial restarted']]);
    await dial(3);

    doc.visibilityState = 'hidden';
    emit(documentListeners, 'visibilitychange');
    doc.visibilityState = 'visible';
    emit(documentListeners, 'visibilitychange');
    assert.deepEqual(sockets[2].closes, [[4000, 'wake dial restarted']]);
    await dial(4);
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('back-to-back visibilitychange, pageshow, and focus send one ping and keep the wakeTimer deadline', async (t) => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const far = readyRelaySocket(identity);
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      far.start();
      return far.ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  await boot.synced();
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  try {
    doc.visibilityState = 'hidden';
    emit(documentListeners, 'visibilitychange');
    doc.visibilityState = 'visible';
    emit(documentListeners, 'visibilitychange');
    emit(windowListeners, 'pageshow');
    emit(windowListeners, 'focus');
    assert.equal(far.pings, 1, 'back-to-back wake events send only one ping');

    t.mock.timers.tick(1_500);
    emit(windowListeners, 'pageshow');
    emit(windowListeners, 'focus');
    assert.equal(far.pings, 1, 'later wake events while probe is in flight send no extra ping');
    assert.deepEqual(far.closes, []);

    t.mock.timers.tick(1_000);
    assert.deepEqual(far.closes.at(0), [4000, 'wake probe unanswered'], 'wakeTimer was not pushed back');
  } finally {
    t.mock.timers.reset();
    boot.resetPairing();
    resetPage();
  }
});

test('plain focus on an active, recently-trafficked connection skips redundant ping while silent focus and pageshow still probe', async (t) => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const far = readyRelaySocket(identity);
  let mono = 1_000;
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      far.start();
      return far.ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    now: () => mono,
    random: () => 0.5,
    updateRequired() {},
  });
  await boot.synced();
  const startWall = Date.now();
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: startWall });
  try {
    emit(windowListeners, 'focus');
    assert.equal(far.pings, 0, 'plain focus with recent traffic skips redundant ping');

    // A backward wall-clock jump does not suppress plain focus after real monotonic silence.
    t.mock.timers.setTime(startWall - 60_000);
    mono += 1_100;
    t.mock.timers.tick(1_100);
    emit(windowListeners, 'focus');
    assert.equal(far.pings, 1, 'plain focus after silence probes normally');

    far.sendPong();
    await new Promise((r) => setImmediate(r));

    emit(windowListeners, 'focus');
    assert.equal(far.pings, 1, 'plain focus right after pong traffic skips redundant ping');

    emit(windowListeners, 'pageshow');
    assert.equal(far.pings, 2, 'pageshow still probes normally');
  } finally {
    t.mock.timers.reset();
    boot.resetPairing();
    resetPage();
  }
});

test('going to background or screen lock suspends cleanly at once without a 30 s grace timer', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  const dialed: Array<{ n: number; resolve(): void }> = [];
  const dial = (n: number) =>
    new Promise<void>((resolve) => (sockets.length >= n ? resolve() : dialed.push({ n, resolve })));
  const ctx = makeCtx(identity);
  const boot = bootPhone(ctx, {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity);
      sockets.push(far);
      for (const waiter of dialed.filter((w) => w.n <= sockets.length)) {
        dialed.splice(dialed.indexOf(waiter), 1);
        waiter.resolve();
      }
      far.start();
      return far.ws;
    },
    suspendApplies: () => true,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  await boot.synced();
  try {
    // Native Android background/screen-lock signal closes cleanly with 1000 background immediately.
    emit(windowListeners, NATIVE_BACKGROUND_EVENT);
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(ctx.backgroundSuspended, true);
    assert.deepEqual(sockets[0].closes, [[1000, 'background']]);

    // Returning from background wakes and redials straight away without probing.
    emit(windowListeners, NATIVE_FOREGROUND_EVENT);
    await dial(2);
    await boot.synced();
    assert.equal(sockets[0].pings, 0, 'suspended socket is not probed on return');
    assert.equal(ctx.backgroundSuspended, false);

    // Page visibility hidden in an installed app (MixdogApp/ UA) also suspends at once without waiting 30 s.
    page.navigator = { userAgent: 'Mozilla/5.0 (Linux; Android 14) MixdogApp/1.5.0' };
    doc.visibilityState = 'hidden';
    emit(documentListeners, 'visibilitychange');
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(ctx.backgroundSuspended, true);
    assert.deepEqual(sockets[1].closes, [[1000, 'background']]);

    // Returning via visibilitychange wakes again, and pagehide also suspends at once.
    doc.visibilityState = 'visible';
    emit(documentListeners, 'visibilitychange');
    await dial(3);
    await boot.synced();
    delete page.navigator;
    emit(windowListeners, 'pagehide');
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(ctx.backgroundSuspended, true);
    assert.deepEqual(sockets[2].closes, [[1000, 'background']]);
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('a media session that replaces another tells mounted previews to resolve their lane URLs again', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const { getMediaSessionEpoch } = await import('../../desktop/src/renderer/remote-media-session-state.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  const ctx = makeCtx(identity);
  const boot = bootPhone(ctx, {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity, { media: true });
      sockets.push(far);
      far.start();
      return far.ws;
    },
    suspendApplies: () => true,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  const before = getMediaSessionEpoch();
  await boot.synced();
  try {
    const first = ctx.mediaSid;
    assert.ok(first, 'the first session published its media key');
    assert.equal(getMediaSessionEpoch(), before, 'nothing was resolved on an earlier session');
    emit(windowListeners, NATIVE_BACKGROUND_EVENT);
    await new Promise((r) => setTimeout(r, 15));
    emit(windowListeners, NATIVE_FOREGROUND_EVENT);
    while (sockets.length < 2) await new Promise((r) => setTimeout(r, 5));
    await boot.synced();
    while (!ctx.mediaSid) await new Promise((r) => setTimeout(r, 5));
    assert.notEqual(ctx.mediaSid, first);
    assert.equal(getMediaSessionEpoch(), before + 1, 'the replacement session re-resolves mounted previews once');
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

async function bootInstalledPhone() {
  page.navigator = { userAgent: 'Mozilla/5.0 (Linux; Android 14) MixdogApp/1.5.0' };
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const far = readyRelaySocket(identity);
  const ctx = makeCtx(identity);
  const boot = bootPhone(ctx, {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      far.start();
      return far.ws;
    },
    suspendApplies: () => true,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  await boot.synced();
  return { boot, ctx, far };
}

test('an installed app sent to the background with a send still out suspends when that send is over', async () => {
  resetPage();
  const { boot, ctx, far } = await bootInstalledPhone();
  try {
    const send = new AbortController();
    boot.sendLink().pending?.(send.signal);
    doc.visibilityState = 'hidden';
    emit(windowListeners, NATIVE_BACKGROUND_EVENT);
    emit(documentListeners, 'visibilitychange');
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(ctx.backgroundSuspended, false, 'the send holds the suspension');
    assert.deepEqual(far.closes, [], 'the socket stays open for the send');

    send.abort();
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(ctx.backgroundSuspended, true);
    assert.deepEqual(far.closes, [[1000, 'background']]);
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('the network coming back does not cancel a suspension that waits for a send', async () => {
  resetPage();
  const { boot, ctx, far } = await bootInstalledPhone();
  try {
    const send = new AbortController();
    boot.sendLink().pending?.(send.signal);
    // The native background signal arrives while the WebView document still reads visible, then the network returns.
    emit(windowListeners, NATIVE_BACKGROUND_EVENT);
    emit(windowListeners, 'online');
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(ctx.backgroundSuspended, false, 'the send still holds the suspension');
    assert.deepEqual(far.closes, []);

    send.abort();
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(ctx.backgroundSuspended, true, 'the suspension followed the send');
    assert.deepEqual(far.closes, [[1000, 'background']]);
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('returning after a freeze recycles straight away, while an unsuspended long hide keeps the wake probe', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  const dialed: Array<{ n: number; resolve(): void }> = [];
  const dial = (n: number) =>
    new Promise<void>((resolve) => (sockets.length >= n ? resolve() : dialed.push({ n, resolve })));
  let clock = 1_000;
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity);
      sockets.push(far);
      for (const waiter of dialed.filter((w) => w.n <= sockets.length)) {
        dialed.splice(dialed.indexOf(waiter), 1);
        waiter.resolve();
      }
      far.start();
      return far.ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    now: () => clock,
    random: () => 0.5,
    updateRequired() {},
  });
  await boot.synced();
  try {
    // Freeze + resume recycles immediately without sending a ping probe.
    emit(documentListeners, 'freeze');
    emit(documentListeners, 'resume');
    assert.equal(sockets[0].pings, 0, 'freeze return skips wake probe');
    assert.deepEqual(sockets[0].closes, [[4000, 'wake recycle']]);
    await dial(2);
    await boot.synced();

    // Long hide (60 s) on a surface where suspendApplies() is false keeps the healthy socket via wake probe.
    doc.visibilityState = 'hidden';
    emit(documentListeners, 'visibilitychange');
    clock += 60_000;
    doc.visibilityState = 'visible';
    emit(documentListeners, 'visibilitychange');
    assert.equal(sockets[1].pings, 1, 'unsuspended long hide probes instead of recycling');
    assert.deepEqual(sockets[1].closes, [], 'healthy socket stays open while probe runs');
    sockets[1].sendPong();
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(sockets.length, 2, 'answering the probe keeps the socket with no redial');
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

// Defect caught: returning from a WebView `freeze` recycled the socket even when a send/dictation pending hold was active.
test('freeze and resume while a pending hold is active probes instead of recycling the socket', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  const dialed: Array<{ n: number; resolve(): void }> = [];
  const dial = (n: number) =>
    new Promise<void>((resolve) => (sockets.length >= n ? resolve() : dialed.push({ n, resolve })));
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity);
      sockets.push(far);
      for (const waiter of dialed.filter((w) => w.n <= sockets.length)) {
        dialed.splice(dialed.indexOf(waiter), 1);
        waiter.resolve();
      }
      far.start();
      return far.ws;
    },
    suspendApplies: () => true,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  await boot.synced();
  try {
    const hold = new AbortController();
    boot.sendLink().pending?.(hold.signal);

    // Backgrounding + WebView freeze + foreground return within grace must keep the held socket and probe it.
    emit(windowListeners, NATIVE_BACKGROUND_EVENT);
    emit(documentListeners, 'freeze');
    emit(documentListeners, 'resume');
    emit(windowListeners, NATIVE_FOREGROUND_EVENT);
    assert.deepEqual(sockets[0].closes, [], 'held socket is not recycled on freeze return');
    assert.equal(sockets[0].pings, 1, 'held socket is probed instead of recycled');
    sockets[0].sendPong();
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(sockets.length, 1, 'healthy held socket stays open with no redial');

    // Once the hold is released, a later freeze + resume recycles as usual.
    hold.abort();
    emit(documentListeners, 'freeze');
    emit(documentListeners, 'resume');
    assert.deepEqual(sockets[0].closes, [[4000, 'wake recycle']]);
    await dial(2);
    await boot.synced();
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('call-deadline wakeProbe does not reset offline backoff while user, foregrounding, and online do', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  let dials = 0;
  const dialed: Array<{ n: number; resolve(): void }> = [];
  const dial = (n: number) => new Promise<void>((resolve) => (dials >= n ? resolve() : dialed.push({ n, resolve })));
  const boot = bootPhone(makeCtx(identity), {
    version: '1.0.0',
    createSocket: () => {
      dials += 1;
      for (const waiter of dialed.filter((w) => w.n <= dials)) {
        dialed.splice(dialed.indexOf(waiter), 1);
        waiter.resolve();
      }
      return refusedSocket();
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  void boot.start().catch(() => undefined);
  const data = doc.documentElement.dataset;
  try {
    // First retry leaves at once; second waits in backoff (~750 ms).
    await dial(2);
    await new Promise((r) => setTimeout(r, 15));
    const scheduledBefore = Number(data.mixdogRemoteRedialAt);
    assert.ok(scheduledBefore > Date.now(), 'backoff timer is armed');

    // A call deadline probe must neither cut the backoff wait nor reset it.
    boot.wakeProbe();
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(dials, 2, 'wakeProbe did not cut the backoff short');
    assert.equal(Number(data.mixdogRemoteRedialAt), scheduledBefore, 'backoff deadline is unchanged');

    // A plain already-foreground focus must also not cut the offline backoff short.
    emit(windowListeners, 'focus');
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(dials, 2, 'already-foreground focus did not cut the backoff short');

    // User retry (REMOTE_WAKE_EVENT) resets backoff and dials immediately.
    emit(windowListeners, REMOTE_WAKE_EVENT);
    await dial(3);
    assert.equal(dials, 3);
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('NATIVE_NETWORK_CHANGE_EVENT recycles the socket once, and online probes a ready socket', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  const dialed: Array<{ n: number; resolve(): void }> = [];
  const dial = (n: number) =>
    new Promise<void>((resolve) => (sockets.length >= n ? resolve() : dialed.push({ n, resolve })));
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity);
      sockets.push(far);
      for (const waiter of dialed.filter((w) => w.n <= sockets.length)) {
        dialed.splice(dialed.indexOf(waiter), 1);
        waiter.resolve();
      }
      far.start();
      return far.ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  await boot.synced();
  try {
    // On a Wi-Fi -> mobile switch in the app, the native network change event recycles once.
    emit(windowListeners, NATIVE_NETWORK_CHANGE_EVENT);
    assert.equal(sockets[0].pings, 0);
    assert.deepEqual(sockets[0].closes, [[4000, 'network changed']]);
    await dial(2);
    await boot.synced();
    assert.equal(sockets.length, 2, 'Wi-Fi to mobile switch recycles once, not twice');
    assert.deepEqual(sockets[1].closes, []);

    // Elsewhere (no native event), window online probes a ready socket immediately.
    emit(windowListeners, 'online');
    assert.equal(sockets[1].pings, 1, 'online probes the ready socket');
    assert.deepEqual(sockets[1].closes, []);
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('bootPhone shows PC offline as soon as a parked socket receives desktop-gone before ready', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  let openedWs: RelaySocket | null = null;
  let markOpened!: () => void;
  const opened = new Promise<void>((resolve) => {
    markOpened = resolve;
  });
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const ws: RelaySocket = {
        binaryType: '',
        bufferedAmount: 0,
        onopen: null,
        onmessage: null,
        onclose: null,
        onerror: null,
        send: () => {},
        close: () => {},
      };
      openedWs = ws;
      queueMicrotask(() => {
        ws.onopen?.();
        ws.onmessage?.({ data: '{"resync":"desktop-gone"}' });
        markOpened();
      });
      return ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  const starting = boot.start().catch(() => undefined);
  try {
    await opened;
    await new Promise((r) => setTimeout(r, 10));
    assert.ok(openedWs);
    assert.equal(doc.documentElement.dataset.mixdogRemoteDesktop, 'offline');
  } finally {
    boot.resetPairing();
    await starting;
    resetPage();
  }
});

test('new phone dialing with hold=1 against an old relay that ignores it still marks PC offline and backs off on 4002', async (t) => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const ctx = makeCtx(identity);
  ctx.wsUrl = () => 'wss://relay.invalid/ws?token=abc&hold=1';
  const dialedUrls: string[] = [];
  const settle = () => new Promise<void>((resolve) => setImmediate(resolve));
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  const boot = bootPhone(ctx, {
    version: conformanceOptions.clientInfo.version,
    createSocket: (url) => {
      dialedUrls.push(url);
      const ws: RelaySocket = {
        binaryType: '',
        bufferedAmount: 0,
        onopen: null,
        onmessage: null,
        onclose: null,
        onerror: null,
        send: () => {},
        close: () => {},
      };
      // Simulate an old relay that ignores &hold=1 and answers 4002 desktop offline at once.
      queueMicrotask(() => ws.onclose?.({ code: 4002, reason: 'desktop offline' }));
      return ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 1,
    updateRequired() {},
  });
  const starting = boot.start().catch(() => undefined);
  try {
    const observedWaits: number[] = [];
    for (let step = 0; step < 9; step++) {
      await settle();
      const redialAt = Number(doc.documentElement.dataset.mixdogRemoteRedialAt || 0);
      if (redialAt > 0) observedWaits.push(redialAt - Date.now());
      t.mock.timers.tick(60_000);
    }
    await settle();
    assert.ok(dialedUrls.length >= 8, `expected repeated redials, got ${dialedUrls.length}`);
    assert.ok(dialedUrls.every((url) => url.endsWith('&hold=1')));
    assert.equal(doc.documentElement.dataset.mixdogRemoteDesktop, 'offline');
    assert.ok(
      observedWaits.includes(60_000),
      `old relay 4002 keeps the 60 s offline ladder (waits: ${observedWaits.join(', ')})`
    );
  } finally {
    boot.resetPairing();
    await starting;
    resetPage();
  }
});

/** The relay page in the app's WebView: the address the app opened (with the launch's offline-list mark unless `mark` is false),
 *  and the native shell's bridge, which records every call and accepts `openHostPicker`. */
function appPage(mark = true) {
  const calls: string[] = [];
  const replaced: string[] = [];
  const address = { hash: mark ? '#mxOfflineList' : '', pathname: '/d/dev/', search: '' };
  page.location = address;
  page.history = {
    state: null,
    replaceState: (_state: unknown, _title: string, url: string) => {
      replaced.push(url);
      address.hash = '';
    },
  };
  (page.window as Record<string, unknown>).mixdogNative = {
    platform: 'android',
    call: async (method: string) => {
      calls.push(method);
      return method === 'openHostPicker' ? true : null;
    },
  };
  return { pickerAsks: () => calls.filter((method) => method === 'openHostPicker').length, replaced };
}

/** A dial the relay answers with the given cleartext words once the socket opens; whatever the phone sends goes nowhere. */
function answeringSocket(dials: RelaySocket[], words: unknown[]) {
  return (): RelaySocket => {
    const ws: RelaySocket = {
      binaryType: '',
      bufferedAmount: 0,
      onopen: null,
      onmessage: null,
      onclose: null,
      onerror: null,
      send: () => {},
      close: () => {},
    };
    dials.push(ws);
    queueMicrotask(() => {
      ws.onopen?.();
      for (const word of words) ws.onmessage?.({ data: JSON.stringify(word) });
    });
    return ws;
  };
}

const settleTurns = async (turns = 20): Promise<void> => {
  for (let i = 0; i < turns; i += 1) await new Promise((r) => setImmediate(r));
};

test('a PC the app opened at launch that the relay says is not connected brings back the app’s PC list at once', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const app = appPage();
  const dials: RelaySocket[] = [];
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: answeringSocket(dials, [{ resync: 'desktop-gone' }]),
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  assert.deepEqual(app.replaced, ['/d/dev/'], 'the mark leaves the address, so a reload is a plain open');
  const starting = boot.start().catch(() => undefined);
  try {
    await settleTurns();
    assert.equal(app.pickerAsks(), 1, 'the app is asked for its PC list');
    assert.equal(doc.documentElement.dataset.mixdogRemoteDesktop, 'offline');
    dials[0].onmessage?.({ data: '{"resync":"desktop-gone"}' });
    await settleTurns();
    assert.equal(app.pickerAsks(), 1, 'asked once');
    assert.equal(dials.length, 1, 'no further dial');
  } finally {
    boot.resetPairing();
    await starting;
    resetPage();
  }
});

test('without the launch mark (one saved PC, or a PC picked from the list) a PC that is not connected keeps the wait', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const app = appPage(false);
  const dials: RelaySocket[] = [];
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: answeringSocket(dials, [{ resync: 'desktop-gone' }]),
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  const starting = boot.start().catch(() => undefined);
  try {
    await settleTurns();
    assert.equal(doc.documentElement.dataset.mixdogRemoteDesktop, 'offline', 'the PC shows offline as before');
    assert.equal(app.pickerAsks(), 0);
    assert.deepEqual(app.replaced, []);
  } finally {
    boot.resetPairing();
    await starting;
    resetPage();
  }
});

test('a PC the app opened at launch that is there but slow keeps its handshake wait', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const app = appPage();
  const dials: RelaySocket[] = [];
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    // The relay hands over the PC's challenge; the PC has not answered the phone's hello yet.
    createSocket: answeringSocket(dials, [createRelayE2EEChallenge()]),
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  const starting = boot.start().catch(() => undefined);
  try {
    await settleTurns();
    assert.equal(app.pickerAsks(), 0);
    assert.equal(doc.documentElement.dataset.mixdogRemoteDesktop, undefined);
    assert.equal(dials.length, 1, 'still on its first dial');
  } finally {
    boot.resetPairing();
    await starting;
    resetPage();
  }
});

test('a PC the app opened at launch that connected and then went away is waited for in place', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const app = appPage();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity);
      sockets.push(far);
      far.start();
      return far.ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  try {
    await boot.synced();
    sockets[0].park();
    await settleTurns();
    assert.equal(doc.documentElement.dataset.mixdogRemoteDesktop, 'offline');
    assert.equal(app.pickerAsks(), 0);
    assert.equal(sockets.length, 1, 'the socket waits parked for the PC’s return');
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

const WALL_START = Date.UTC(2026, 0, 1, 9, 0, 0);
const HANDSHAKE = ['open', 'challenge', 'e2ee-ready', 'initialize', 'synced', 'usable'];

/** A connection timeline on a clock only the test moves (failing from its `failAt`-th read on), whose frames paint when the test says. */
function timelineRig(options: { coldStart?: boolean; failAt?: number } = {}) {
  let mono = 1_000;
  let reads = 0;
  const frames: Array<() => void> = [];
  let frameAsked: (() => void) | undefined;
  const timeline = createConnectionTimeline(
    {
      now: () => {
        reads += 1;
        if (options.failAt !== undefined && reads >= options.failAt) throw new Error('clock failed');
        return mono;
      },
      wallNow: () => WALL_START + mono,
      frame: (callback) => {
        frames.push(callback);
        frameAsked?.();
      },
    },
    options.coldStart ? { mono: 120, wall: WALL_START } : null
  );
  return {
    timeline,
    advance: (ms: number) => {
      mono += ms;
    },
    pendingFrames: () => frames.length,
    /** Resolves once a frame is asked for; fails the test if none is within 2 s. */
    framed: () =>
      frames.length > 0
        ? Promise.resolve()
        : new Promise<void>((resolve, reject) => {
            const timer = setTimeout(() => reject(new Error('no frame was asked for')), 2_000);
            frameAsked = () => {
              clearTimeout(timer);
              frameAsked = undefined;
              resolve();
            };
          }),
    paint: () => {
      for (const frame of frames.splice(0)) frame();
    },
    /** Resolves once `count` records exist; fails the test if they do not within 2 s. */
    recorded: (count: number) =>
      new Promise<void>((resolve, reject) => {
        if (timeline.records().length >= count) return resolve();
        const timer = setTimeout(() => reject(new Error(`record ${count} never came`)), 2_000);
        const off = timeline.subscribe(() => {
          if (timeline.records().length < count) return;
          clearTimeout(timer);
          off();
          resolve();
        });
      }),
    summary: () =>
      timeline.records().map((record) => ({
        path: record.path,
        ended: record.endedReason,
        phases: record.phases.map((entry) => entry.phase),
      })),
  };
}

test('a return that begins before the suspended socket’s background close lands is timed on its own new socket', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  const rig = timelineRig({ coldStart: true });
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity);
      sockets.push(far);
      far.start();
      return far.ws;
    },
    suspendApplies: () => true,
    visualizePanels: () => [],
    random: () => 0.5,
    timeline: rig.timeline,
    updateRequired() {},
  });
  try {
    await boot.synced();
    rig.timeline.coverHidden();
    await rig.framed();
    rig.paint();
    assert.deepEqual(rig.summary(), [{ path: 'cold', ended: undefined, phases: ['page-load', 'dial', ...HANDSHAKE] }]);

    emit(windowListeners, NATIVE_BACKGROUND_EVENT);
    emit(windowListeners, NATIVE_FOREGROUND_EVENT);
    assert.deepEqual(sockets[0].closes, [], 'the foreground came before the suspended socket closed');
    await rig.framed();
    rig.paint();
    assert.deepEqual(sockets[0].closes, [[1000, 'background']], 'its background close landed during the return');
    assert.equal(sockets.length, 2);
    assert.deepEqual(rig.summary()[0], { path: 'return', ended: undefined, phases: ['dial', ...HANDSHAKE] });
    assert.equal(rig.timeline.records()[0].retries, 0, 'the old socket’s close is not a retry of the return');
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('a probe the relay answers while the core is silent never makes a return usable', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  const rig = timelineRig({ coldStart: true });
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity, { autoPong: true });
      sockets.push(far);
      far.start();
      return far.ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    timeline: rig.timeline,
    updateRequired() {},
  });
  const holds: boolean[] = [];
  boot.onCatchUp((holding) => holds.push(holding));
  try {
    await boot.synced();
    rig.timeline.coverHidden();
    await rig.framed();
    rig.paint();
    sockets[0].holdCore();
    doc.visibilityState = 'hidden';
    emit(documentListeners, 'visibilitychange');
    doc.visibilityState = 'visible';
    emit(documentListeners, 'visibilitychange');
    assert.equal(sockets[0].pings, 1, 'the return probed the socket it kept');
    await sockets[0].asked('feed/heads');
    assert.deepEqual(holds, [true], 'a pong cannot release historical session frames');
    assert.equal(rig.pendingFrames(), 0, 'the relay’s pong alone asks for no frame');
    assert.equal(rig.timeline.records().length, 1, 'the return still waits for the core');

    sockets[0].releaseCore();
    await rig.framed();
    assert.deepEqual(holds, [true, false], 'the core confirmation releases the hold');
    rig.paint();
    assert.deepEqual(rig.summary()[0], { path: 'return', ended: undefined, phases: ['probe', 'synced', 'usable'] });
    assert.equal(sockets.length, 1, 'the kept socket served the return');
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('a clock that fails at a later mark ends its timeline with a reason and changes nothing the connection shows', async () => {
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const win = page.window as { dispatchEvent(event: { type: string }): boolean };
  const shown = async (timeline?: ConnectionTimeline): Promise<string[]> => {
    resetPage();
    const seen: string[] = [];
    const dispatch = win.dispatchEvent;
    win.dispatchEvent = (event) => {
      const data = doc.documentElement.dataset;
      seen.push(`${event.type} ${data.mixdogRemoteConnection ?? '-'} ${data.mixdogRemotePhase ?? '-'}`);
      return dispatch(event);
    };
    const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
    let secondDial!: () => void;
    const redialed = new Promise<void>((resolve) => (secondDial = resolve));
    const boot = bootPhone(makeCtx(identity), {
      version: conformanceOptions.clientInfo.version,
      createSocket: () => {
        const far = readyRelaySocket(identity);
        sockets.push(far);
        if (sockets.length === 2) secondDial();
        far.start();
        return far.ws;
      },
      suspendApplies: () => true,
      visualizePanels: () => [],
      random: () => 0.5,
      ...(timeline ? { timeline } : {}),
      updateRequired() {},
    });
    try {
      await boot.synced();
      timeline?.coverHidden();
      emit(windowListeners, NATIVE_BACKGROUND_EVENT);
      emit(windowListeners, NATIVE_FOREGROUND_EVENT);
      await redialed;
      await boot.synced();
      return seen;
    } finally {
      win.dispatchEvent = dispatch;
      boot.resetPairing();
      resetPage();
    }
  };
  const untimed = await shown();
  // Read 3 is the cold start's challenge; read 10 the return's open, after the cold start ended with the background.
  for (const [failAt, failed] of [
    [3, 'cold'],
    [10, 'return'],
  ] as const) {
    const rig = timelineRig({ coldStart: true, failAt });
    assert.deepEqual(
      await shown(rig.timeline),
      untimed,
      `a clock failing from read ${failAt} on changes nothing shown`
    );
    rig.paint();
    assert.deepEqual(
      rig.summary().find((record) => record.ended === 'recorder fault')?.path,
      failed,
      'the wait running when the clock failed ended with a reason'
    );
  }
});

test('no timeline counts the approval: a network change or retry while the PC is asked starts none', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const ctx = makeCtx(identity);
  ctx.everPaired = false;
  ctx.token = '';
  let approve!: () => void;
  ctx.waitForCredential = () => new Promise<void>((resolve) => (approve = resolve));
  const rig = timelineRig({ coldStart: true });
  const boot = bootPhone(ctx, {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity);
      far.start();
      return far.ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    timeline: rig.timeline,
    updateRequired() {},
  });
  try {
    const starting = boot.start();
    rig.advance(60_000);
    emit(windowListeners, NATIVE_NETWORK_CHANGE_EVENT);
    emit(windowListeners, REMOTE_WAKE_EVENT);
    approve();
    await starting;
    await boot.synced();
    rig.timeline.coverHidden();
    await rig.framed();
    rig.paint();
    assert.deepEqual(rig.summary(), [{ path: 'pairing', ended: undefined, phases: ['dial', ...HANDSHAKE] }]);
    const [pairing] = rig.timeline.records();
    assert.equal(pairing.startedWallMs, WALL_START + 61_000, 'it starts when the credential arrived');
    assert.equal(pairing.totalMs, 0, 'the clock moved only while the PC was asked');
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('a parked socket taken over for the PC’s return is timed as a reuse, never as a fresh dial', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  const rig = timelineRig({ coldStart: true });
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity);
      sockets.push(far);
      far.start();
      return far.ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    timeline: rig.timeline,
    updateRequired() {},
  });
  try {
    await boot.synced();
    rig.timeline.coverHidden();
    await rig.framed();
    rig.paint();
    sockets[0].park();
    // The session handles the relay's word on its own turn; the socket waits parked for the desktop's next challenge.
    await new Promise((r) => setImmediate(r));
    sockets[0].rechallenge();
    await rig.framed();
    rig.paint();
    assert.equal(sockets.length, 1, 'no socket was dialed');
    assert.deepEqual(rig.summary()[0], {
      path: 'redial',
      ended: undefined,
      phases: ['reuse', 'challenge', 'e2ee-ready', 'initialize', 'synced', 'usable'],
    });
    assert.equal(rig.timeline.records()[0].reason, 'close 1012', 'the desktop leg’s end started it');
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('a parked socket taken over and left before its challenge is still recorded as a reuse', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  const rig = timelineRig({ coldStart: true });
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity);
      sockets.push(far);
      far.start();
      return far.ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    timeline: rig.timeline,
    updateRequired() {},
  });
  try {
    await boot.synced();
    rig.timeline.coverHidden();
    await rig.framed();
    rig.paint();
    // The redial's open states its phase as it starts; the connector selects the parked socket in that same turn.
    const takeover = new Promise<void>((resolve) => {
      const off = subscribeRemoteConnectionState(() => {
        if (doc.documentElement.dataset.mixdogRemotePhase !== 'websocket') return;
        off();
        resolve();
      });
    });
    sockets[0].park();
    await takeover;
    emit(windowListeners, NATIVE_BACKGROUND_EVENT);
    assert.equal(sockets.length, 1, 'the open took over the parked socket');
    assert.deepEqual(rig.summary()[0], { path: 'redial', ended: 'background', phases: ['reuse'] });
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('a return to a socket that connected and synced while the tab was hidden ends with a reason, asking the core nothing', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  let dialed!: () => void;
  const firstDial = new Promise<void>((resolve) => (dialed = resolve));
  const rig = timelineRig({ coldStart: true });
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity, { autoPong: true });
      sockets.push(far);
      dialed();
      return far.ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    timeline: rig.timeline,
    updateRequired() {},
  });
  try {
    const starting = boot.start();
    await firstDial;
    // A plain tab keeps its socket while hidden: this one finishes its handshake and its first sync there.
    doc.visibilityState = 'hidden';
    emit(documentListeners, 'visibilitychange');
    sockets[0].start();
    await starting;
    await boot.synced();
    doc.visibilityState = 'visible';
    emit(documentListeners, 'visibilitychange');
    assert.equal(sockets[0].pings, 1, 'the return probed the socket it kept');
    await rig.recorded(2);
    assert.deepEqual(rig.summary(), [
      { path: 'return', ended: 'no check due', phases: ['probe'] },
      { path: 'cold', ended: 'background', phases: ['page-load', 'dial'] },
    ]);
    assert.equal(sockets[0].methods.includes('feed/heads'), false, 'no feed check was asked of the core');
    assert.equal(sockets.length, 1);
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('a return whose feed check is held past a silent call’s probe ends usable, with its whole duration', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  const rig = timelineRig({ coldStart: true });
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity, { autoPong: true });
      sockets.push(far);
      far.start();
      return far.ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    timeline: rig.timeline,
    updateRequired() {},
  });
  try {
    await boot.synced();
    rig.timeline.coverHidden();
    await rig.framed();
    rig.paint();
    sockets[0].holdCore();
    doc.visibilityState = 'hidden';
    emit(documentListeners, 'visibilitychange');
    doc.visibilityState = 'visible';
    emit(documentListeners, 'visibilitychange');
    // The return's pong starts the feed check, which the core does not answer yet.
    await sockets[0].asked('feed/heads');
    rig.advance(6_000);
    // What a call silent or overdue on the wire does (remote-shim-call-watch.ts): probe the leg, which the relay answers.
    boot.wakeProbe();
    assert.equal(sockets[0].pings, 2, 'the silent call probed the socket again');
    rig.advance(1_500);
    // The relay's answer to that probe is handled before the core's answer, which arrives after it on the same socket.
    sockets[0].releaseCore();
    await rig.framed();
    rig.paint();
    const [returned] = rig.timeline.records();
    assert.deepEqual(
      [returned.path, returned.endedReason, returned.phases.map(({ phase, atMs }) => [phase, atMs])],
      [
        'return',
        undefined,
        [
          ['probe', 0],
          ['synced', 7_500],
          ['usable', 7_500],
        ],
      ]
    );
    assert.equal(returned.totalMs, 7_500);
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('opens whose socket cannot be made are retries of their wait, leaving no dial behind', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  let refused = 0;
  let thirdRefusal!: () => void;
  const refusedThrice = new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('the third open never came')), 3_000);
    thirdRefusal = () => {
      clearTimeout(timer);
      resolve();
    };
  });
  const rig = timelineRig({ coldStart: true });
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      refused += 1;
      if (refused === 3) thirdRefusal();
      throw new SyntaxError('refused socket');
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    timeline: rig.timeline,
    updateRequired() {},
  });
  const starting = boot.start().catch(() => undefined);
  try {
    await refusedThrice;
    // The page leaves: the cold start ends with what it holds.
    doc.visibilityState = 'hidden';
    emit(documentListeners, 'visibilitychange');
    const [cold] = rig.timeline.records();
    assert.deepEqual(
      [cold.path, cold.endedReason, cold.retries, cold.retryReason, cold.phases.map(({ phase }) => phase)],
      ['cold', 'background', 2, 'open failed', ['page-load']]
    );
  } finally {
    boot.resetPairing();
    await starting;
    resetPage();
  }
});

test('a recorder that throws at every call stops nothing: registration, the dial, the sync and a return go on', async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const ctx = makeCtx(identity);
  let registrations = 0;
  ctx.ensureClientRegistration = async () => void registrations++;
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  let redialed!: () => void;
  const secondDial = new Promise<void>((resolve) => (redialed = resolve));
  const failing = new Proxy({} as ConnectionTimeline, {
    get() {
      throw new Error('recorder failed');
    },
  });
  const boot = bootPhone(ctx, {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity);
      sockets.push(far);
      if (sockets.length === 2) redialed();
      far.start();
      return far.ws;
    },
    suspendApplies: () => true,
    visualizePanels: () => [],
    random: () => 0.5,
    timeline: failing,
    updateRequired() {},
  });
  try {
    await boot.start();
    await boot.synced();
    assert.equal(registrations, 1, 'registration ran after the recorder failed to begin');
    assert.equal(doc.documentElement.dataset.mixdogRemoteConnection, 'connected');
    emit(windowListeners, NATIVE_BACKGROUND_EVENT);
    emit(windowListeners, NATIVE_FOREGROUND_EVENT);
    await secondDial;
    await boot.synced();
    assert.equal(doc.documentElement.dataset.mixdogRemoteConnection, 'connected', 'the return connected again');
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test("a send's link is present in front, live on its pairing's ready link, and says each change", async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const sockets: Array<ReturnType<typeof readyRelaySocket>> = [];
  const dialWaiters: Array<{ n: number; resolve(): void }> = [];
  const dialed = (n: number) =>
    new Promise<void>((resolve) => (sockets.length >= n ? resolve() : dialWaiters.push({ n, resolve })));
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity, { autoPong: true });
      sockets.push(far);
      for (const waiter of dialWaiters.filter((w) => w.n <= sockets.length)) {
        dialWaiters.splice(dialWaiters.indexOf(waiter), 1);
        waiter.resolve();
      }
      far.start();
      return far.ws;
    },
    suspendApplies: () => true,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired() {},
  });
  try {
    await boot.synced();
    const link = boot.sendLink();
    let told = 0;
    link.onChange(() => (told += 1));
    const wasTold = (): boolean => {
      const any = told > 0;
      told = 0;
      return any;
    };
    assert.deepEqual([link.present(), link.live()], [true, true], 'in front, on a ready link');
    doc.visibilityState = 'hidden';
    emit(documentListeners, 'visibilitychange');
    assert.equal(wasTold(), true);
    assert.deepEqual([link.present(), link.live()], [false, false], 'hidden, its socket still up');
    doc.visibilityState = 'visible';
    emit(documentListeners, 'visibilitychange');
    assert.equal(wasTold(), true);
    assert.deepEqual([link.present(), link.live()], [true, true]);
    emit(windowListeners, NATIVE_BACKGROUND_EVENT);
    assert.equal(wasTold(), true);
    assert.deepEqual([link.present(), link.live()], [false, false], 'suspended by the native app');
    emit(windowListeners, NATIVE_FOREGROUND_EVENT);
    assert.equal(wasTold(), true);
    assert.equal(link.present(), true, 'in front again, whatever its link');
    await dialed(2);
    await boot.synced();
    assert.equal(link.live(), true, "the same pairing's link is ready again");
    emit(documentListeners, 'freeze');
    assert.equal(wasTold(), true);
    assert.deepEqual([link.present(), link.live()], [false, false], 'frozen');
    emit(documentListeners, 'resume');
    assert.equal(wasTold(), true);
    assert.equal(link.present(), true, 'resumed');
    await dialed(3);
    await boot.synced();
    assert.equal(link.live(), true);
    assert.equal(link.ended(), false);
    boot.resetPairing();
    assert.equal(wasTold(), true);
    assert.equal(link.ended(), true, 'a pairing change ends it');
    assert.equal(link.live(), false);
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test("a send's link taken before the first connection ends when the PC refuses this app's version", async () => {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const identity = await generateRelayE2EEServerIdentity();
  const refusals: unknown[] = [];
  const boot = bootPhone(makeCtx(identity), {
    version: conformanceOptions.clientInfo.version,
    createSocket: () => {
      const far = readyRelaySocket(identity, { refuseVersion: true });
      far.start();
      return far.ws;
    },
    suspendApplies: () => false,
    visualizePanels: () => [],
    random: () => 0.5,
    updateRequired: (reason) => refusals.push(reason),
  });
  const link = boot.sendLink();
  let told = 0;
  link.onChange(() => (told += 1));
  try {
    assert.equal(link.ended(), false, 'no connection yet: it may still become live');
    await assert.rejects(boot.start());
    assert.equal(refusals.length, 1, 'the PC refused this version');
    assert.equal(link.ended(), true, 'the link can never become live');
    assert.equal(link.live(), false);
    assert.ok(told > 0, 'and its send was told');
  } finally {
    boot.resetPairing();
    resetPage();
  }
});
