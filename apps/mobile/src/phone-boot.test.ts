// The page's lifecycle link while the first connection is still being dialed (phone-boot.ts `link`): the post-approval recovery
// (remote-shim-pairing.ts `verifyApprovedConnection`, `ctx.phone.recycle()`) wakes the dial through it.
import assert from 'node:assert/strict';
import test from 'node:test';
import {
  NATIVE_BACKGROUND_EVENT,
  NATIVE_FOREGROUND_EVENT,
  NATIVE_NETWORK_CHANGE_EVENT,
  REMOTE_WAKE_EVENT,
  type RelaySocket,
  bootInstalledPhone,
  conformanceOptions,
  doc,
  documentListeners,
  emit,
  generateRelayE2EEServerIdentity,
  makeCtx,
  page,
  readyRelaySocket,
  refusedSocket,
  resetPage,
  windowListeners,
} from './phone-boot-fixtures.ts';

const until = async (ready: () => boolean): Promise<void> => {
  while (!ready()) await new Promise((resolve) => setTimeout(resolve, 5));
};

test('before the first connection the boot hands out the link being dialed, and its wake cuts the redial wait', async (t) => {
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
  // The backoff runs on a clock only the test moves, so it cannot run out before the wake.
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: Date.now() });
  void boot.start().catch(() => undefined);
  const data = doc.documentElement.dataset;
  try {
    // The first redial of an outage leaves at once; the one after it waits out a backoff of hundreds of ms.
    while (dials < 2) {
      await new Promise((resolve) => setImmediate(resolve));
      if (dials < 2) t.mock.timers.tick(1);
    }
    assert.ok(boot.link, 'the link of the dial in progress');
    // The page's connection line counts down to that redial.
    while (!(Number(data.mixdogRemoteRedialAt) > Date.now())) await new Promise((resolve) => setImmediate(resolve));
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
    assert.equal(ctx.backgroundSuspended, true);
    await until(() => sockets[0].closes.length > 0);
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
    assert.equal(ctx.backgroundSuspended, true);
    await until(() => sockets[1].closes.length > 0);
    assert.deepEqual(sockets[1].closes, [[1000, 'background']]);

    // Returning via visibilitychange wakes again, and pagehide also suspends at once.
    doc.visibilityState = 'visible';
    emit(documentListeners, 'visibilitychange');
    await dial(3);
    await boot.synced();
    delete page.navigator;
    emit(windowListeners, 'pagehide');
    assert.equal(ctx.backgroundSuspended, true);
    await until(() => sockets[2].closes.length > 0);
    assert.deepEqual(sockets[2].closes, [[1000, 'background']]);
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

// Defect caught: leaving the app mid-dictation suspended the socket before the take's audio was ready to upload.
test('an installed app sent to the background suspends once the work the renderer holds it for is over', async () => {
  resetPage();
  const { holdsConnection } = await import('../../desktop/src/renderer/connection-hold.ts');
  const { boot, ctx, far } = await bootInstalledPhone();
  try {
    const release = holdsConnection();
    emit(windowListeners, NATIVE_BACKGROUND_EVENT);
    await new Promise((r) => setTimeout(r, 15));
    assert.deepEqual(far.closes, [], 'the socket stays open for the take');
    release();
    await until(() => far.closes.length > 0);
    assert.equal(ctx.backgroundSuspended, true);
    assert.deepEqual(far.closes, [[1000, 'background']]);
  } finally {
    boot.resetPairing();
    resetPage();
  }
});

test('an installed app sent to the background with a send still out suspends when that send is over, though the network came back', async () => {
  resetPage();
  const { boot, ctx, far } = await bootInstalledPhone();
  try {
    const send = new AbortController();
    boot.sendLink().pending?.(send.signal);
    // The native background signal arrives while the WebView document still reads visible, then the network returns.
    emit(windowListeners, NATIVE_BACKGROUND_EVENT);
    emit(windowListeners, 'online');
    doc.visibilityState = 'hidden';
    emit(documentListeners, 'visibilitychange');
    await new Promise((r) => setTimeout(r, 15));
    assert.equal(ctx.backgroundSuspended, false, 'the send still holds the suspension');
    assert.deepEqual(far.closes, []);

    send.abort();
    await until(() => far.closes.length > 0);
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
    assert.ok(openedWs);
    await until(() => doc.documentElement.dataset.mixdogRemoteDesktop === 'offline');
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
