import assert from 'node:assert/strict';
import test from 'node:test';
import {
  NATIVE_BACKGROUND_EVENT,
  NATIVE_FOREGROUND_EVENT,
  type RelaySocket,
  answeringSocket,
  appPage,
  conformanceOptions,
  createRelayE2EEChallenge,
  doc,
  documentListeners,
  emit,
  generateRelayE2EEServerIdentity,
  makeCtx,
  readyRelaySocket,
  resetPage,
  settleTurns,
  windowListeners,
} from './phone-boot-fixtures.ts';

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
    updateRequired: (...refusal) => refusals.push(refusal),
  });
  const link = boot.sendLink();
  let told = 0;
  link.onChange(() => (told += 1));
  try {
    assert.equal(link.ended(), false, 'no connection yet: it may still become live');
    await assert.rejects(boot.start());
    assert.deepEqual(refusals, [['clientOutdated', '99.0.0']], 'the PC refused this version and named its own');
    assert.equal(link.ended(), true, 'the link can never become live');
    assert.equal(link.live(), false);
    assert.ok(told > 0, 'and its send was told');
  } finally {
    boot.resetPairing();
    resetPage();
  }
});
