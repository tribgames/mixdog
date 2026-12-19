// biome-ignore-all lint/style/noNonNullAssertion: test fixtures, held to the *.test.* override's rules
import { readFileSync } from 'node:fs';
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
function readyRelaySocket(
  identity: Identity,
  options: { autoPong?: boolean; refuseVersion?: boolean; media?: boolean } = {}
) {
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

export {
  type ConnectionTimeline,
  HANDSHAKE,
  NATIVE_BACKGROUND_EVENT,
  NATIVE_FOREGROUND_EVENT,
  NATIVE_NETWORK_CHANGE_EVENT,
  REMOTE_WAKE_EVENT,
  type RelaySocket,
  WALL_START,
  answeringSocket,
  appPage,
  bootInstalledPhone,
  conformanceOptions,
  createRelayE2EEChallenge,
  doc,
  documentListeners,
  emit,
  generateRelayE2EEServerIdentity,
  makeCtx,
  page,
  readyRelaySocket,
  refusedSocket,
  resetPage,
  settleTurns,
  subscribeRemoteConnectionState,
  timelineRig,
  windowListeners,
};
