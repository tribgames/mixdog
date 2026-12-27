import assert from 'node:assert/strict';
import test from 'node:test';
import {
  type RelaySocket,
  answeringSocket,
  appPage,
  conformanceOptions,
  doc,
  generateRelayE2EEServerIdentity,
  makeCtx,
  readyRelaySocket,
  resetPage,
  settleTurns,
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
