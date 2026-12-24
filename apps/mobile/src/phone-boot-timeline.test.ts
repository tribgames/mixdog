import assert from 'node:assert/strict';
import test from 'node:test';
import {
  type ConnectionTimeline,
  HANDSHAKE,
  NATIVE_BACKGROUND_EVENT,
  NATIVE_FOREGROUND_EVENT,
  NATIVE_NETWORK_CHANGE_EVENT,
  REMOTE_WAKE_EVENT,
  WALL_START,
  conformanceOptions,
  doc,
  documentListeners,
  emit,
  generateRelayE2EEServerIdentity,
  makeCtx,
  page,
  readyRelaySocket,
  resetPage,
  settleTurns,
  subscribeRemoteConnectionState,
  timelineRig,
  windowListeners,
} from './phone-boot-fixtures.ts';
import { reportConnectionTimings } from '../../desktop/src/renderer/remote-connection-report.ts';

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

test('a cold start and a return each reach the PC as one line, after the screen is usable', async () => {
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
  reportConnectionTimings(rig.timeline, {
    platform: 'web',
    appVersion: '',
    pageVersion: '1.0.0',
    launchTimes: async () => null,
    live: () => boot.sendLink().live(),
    send: (text) => boot.client()?.notify('remote/connectionTimeline', { text }),
  });
  const lines = () =>
    sockets.map(({ methods }) => methods.filter((method) => method === 'remote/connectionTimeline').length);
  try {
    await boot.synced();
    rig.timeline.coverHidden();
    await rig.framed();
    await settleTurns();
    assert.deepEqual(lines(), [0], 'nothing before the screen is usable');
    rig.paint();
    await sockets[0].asked('remote/connectionTimeline');
    emit(windowListeners, NATIVE_BACKGROUND_EVENT);
    emit(windowListeners, NATIVE_FOREGROUND_EVENT);
    await rig.framed();
    rig.paint();
    await sockets[1].asked('remote/connectionTimeline');
    await settleTurns();
    assert.deepEqual(lines(), [1, 1]);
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
  const refusedThrice = new Promise<void>((resolve) => {
    thirdRefusal = resolve;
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
