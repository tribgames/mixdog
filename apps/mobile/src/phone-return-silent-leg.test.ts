// A phone that comes back after the PC let its session go (docs/remote-transport.md §5 "Resume"): the whole page client over the
// PC end's real encryption and transport, with the page's clock moved only by the test.
import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import test from 'node:test';
import { isRemoteConnectionOutage } from '../../desktop/src/renderer/remote-connection-state.ts';
import { REMOTE_TRANSPORT_MAX_MESSAGE_BYTES } from '../../desktop/src/shared/remote-transport.ts';
import {
  conformanceOptions,
  doc,
  documentListeners,
  emit,
  generateRelayE2EEServerIdentity,
  makeCtx,
  page,
  resetPage,
} from './phone-boot-fixtures.ts';
import type { PhoneEnv } from './phone-boot.ts';
import { pc, settle, type Socket } from './relay-pc-fixtures.ts';

const PC_KEEPS_MS = 600_000;
const FINGERPRINT = Array.from({ length: 32 }, (_, i) => (i + 16).toString(16).toUpperCase()).join(':');
const SDP = `v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\na=fingerprint:sha-256 ${FINGERPRINT}\r\n`;

/** A direct path that answers the PC's offer and never connects. */
class UnconnectedPeer {
  connectionState = 'new';
  localDescription: unknown = null;
  async setRemoteDescription(): Promise<void> {}
  async createAnswer(): Promise<unknown> {
    return { type: 'answer', sdp: SDP };
  }
  async setLocalDescription(description: unknown): Promise<void> {
    this.localDescription = description;
  }
  async addIceCandidate(): Promise<void> {}
  close(): void {}
}

const connection = (): string | undefined => doc.documentElement.dataset.mixdogRemoteConnection;

/** The page's environment over the sockets it dials, on the test's clock. */
const envOf = (createSocket: () => Socket, now: () => number): PhoneEnv => ({
  version: conformanceOptions.clientInfo.version,
  createSocket,
  suspendApplies: () => true,
  visualizePanels: () => [],
  webrtc: {
    createPeer: () => new UnconnectedPeer() as unknown as RTCPeerConnection,
    visible: () => doc.visibilityState === 'visible',
    log: () => {},
  },
  random: () => 0.5,
  now,
  updateRequired() {},
});

type Asked = { id?: number; method: string };
const row = (id: string) => ({
  id,
  preview: '',
  title: 'T',
  updatedAt: 1,
  messageCount: 0,
  cwd: '/w',
  classification: {},
  projectPath: null,
});

/** What the core answers `asked` with; the conversation asked for stands at `seq`. `shown`: the conversations the page is subscribed to. */
function answersOf({ id, method }: Asked, seq: number, threadId = 't1', shown: readonly string[] = ['t1']): unknown[] {
  const thread = row(threadId);
  if (id === undefined) return [];
  if (method === 'initialize') return [{ id, result: conformanceOptions.initializeResult }];
  if (method === 'app/subscribe')
    return [{ id, result: { subscription: { id: 'app-sub', mode: 'resume', epoch: 'e1', startSeq: 1 } } }];
  if (method === 'thread/resume')
    return [
      {
        id,
        result: {
          thread,
          subscription: { id: `sub-${threadId}-${seq}`, mode: 'snapshot', epoch: 'e1', startSeq: seq + 1 },
        },
      },
      {
        method: 'thread/snapshot',
        params: { thread, items: [], state: { title: 'T' } },
        feed: { id: threadId, epoch: 'e1', seq },
      },
    ];
  if (method === 'feed/heads')
    return [
      {
        id,
        result: {
          feedIds: ['app', ...shown],
          positions: [{ epoch: 'e1', seq: 0 }, ...shown.map(() => ({ epoch: 'e1', seq }))],
        },
      },
    ];
  return [{ id, result: {} }];
}

test('back after the PC let its session go, on a leg that dies under the restore: the conversation shows within seconds, each call run once', async (t) => {
  resetPage();
  page.navigator = { userAgent: 'Mozilla/5.0 (Linux; Android 14) MixdogApp/1.5.8' };
  const { bootPhone } = await import('./phone-boot.ts');
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.UTC(2026, 11, 22, 4, 20, 45) });
  let mono = 1_000;
  const identity = await generateRelayE2EEServerIdentity();
  const offer = { resume: true, binaryRecords: true };
  // The session the phone left with, and the one it makes on its return: the PC keeps nothing of the first by then.
  const left = await pc(offer, identity);
  const made = await pc(offer, identity);
  const [first, silent, next] = [left.socket(), made.socket(), made.socket()];
  const sockets: Socket[] = [first, silent, next];
  let dials = 0;
  const at = { far: left, socket: first, seq: 10, answered: 0 };
  /** The leg under the restore: what the core answers from here on is lost with it. */
  let dead = false;
  const turn = async (): Promise<void> => {
    await settle();
    while (at.answered < at.far.delivered.length) {
      const asked = at.far.delivered[at.answered++] as Asked;
      for (const frame of answersOf(asked, at.seq)) {
        if (at.socket === silent && asked.method !== 'initialize') dead = true;
        await at.far.send(at.socket, frame, dead ? 0 : undefined);
      }
    }
  };
  const move = (ms: number): void => {
    mono += ms;
    t.mock.timers.tick(ms);
  };
  /** Waits for `done`, with each step of the page's clock settled before the next. */
  const until = async (done: () => boolean, what: string): Promise<void> => {
    for (let moved = 0; !done(); moved += 10) {
      assert.ok(moved < 5_000, `${what} within 5 s`);
      move(10);
      await turn();
    }
  };
  const pass = async (ms: number): Promise<void> => {
    for (let rest = ms; rest > 0; rest -= 250) {
      move(250);
      // What the turn answered is taken in the next.
      for (let before = -1; before !== at.answered; ) {
        before = at.answered;
        await turn();
      }
    }
  };
  const asked = (method: string): number =>
    (made.delivered as Asked[]).filter((message) => message.method === method).length;

  const boot = bootPhone(
    makeCtx(identity),
    envOf(
      () => sockets[dials++]!,
      () => mono
    )
  );
  try {
    void boot.setVisibleSessions(['t1']).catch(() => undefined);
    await until(() => dials === 1, 'the first dial');
    left.challenge(first);
    await until(() => connection() === 'connected', 'the first visit');

    doc.visibilityState = 'hidden';
    emit(documentListeners, 'visibilitychange');
    await until(() => first.closes.length === 1, 'the suspension');
    assert.deepEqual(first.closes, [[1000, 'background']]);
    move(PC_KEEPS_MS + 37_000);

    Object.assign(at, { far: made, socket: silent, seq: 20, answered: 0 });
    doc.visibilityState = 'visible';
    emit(documentListeners, 'visibilitychange');
    await until(() => dials === 2, 'the dial of the return');
    made.challenge(silent);
    await until(() => asked('initialize') === 1, 'the full connection the refused resume falls back to');
    assert.deepEqual(
      silent.words().map((word) => word.type),
      ['e2ee-resume', 'e2ee-hello'],
      'the session past its window was refused, and a new one made on the same leg'
    );
    await made.say(silent, {
      v: 1,
      t: 'offer',
      sessionId: made.session(),
      connectionId: 'conn-0001',
      generation: 1,
      sdp: SDP,
      fingerprints: [{ algorithm: 'sha-256', value: FINGERPRINT }],
      iceServers: [],
    });
    await until(() => made.controls.some((control) => control.t === 'answer'), 'the answer to the direct offer');
    await until(() => asked('app/subscribe') === 1 && asked('thread/resume') === 1, 'the restore of what was open');
    await turn();
    made.lose(silent);
    const lost = made.sent() - 2;
    assert.ok(dead && lost >= 3, `${lost} answers were lost with the leg`);
    assert.equal(connection(), 'syncing', 'the page waits for them');
    // The user sends into the leg that already died.
    const sent = boot.client()!.call('turn/start', { threadId: 't1' } as never);
    sent.catch(() => undefined);

    await pass(8_000);
    assert.deepEqual(silent.closes, [[4000, 'wake probe unanswered']], 'the page gave the dead leg up by itself');
    assert.equal(dials, 3, 'and dialed the next');
    assert.equal(isRemoteConnectionOutage(false), true, 'which the page shows as a lost connection');
    dead = false;
    at.socket = next;
    made.challenge(next);
    await until(() => connection() === 'connected', 'the session taken up');
    assert.equal(isRemoteConnectionOutage(false), false);
    // What the phone never acknowledged goes again, as the PC's transport does.
    for (let index = 2; index < 2 + lost; index += 1) made.resend(next, index);
    let shown = false;
    void Promise.all([boot.synced(), sent]).then(() => {
      shown = true;
    });
    await until(() => shown, 'the conversation and the answer to the send');
    assert.equal(boot.client()!.store.thread('t1')?.feed.seq, 20, 'the conversation as it stands now');
    assert.equal(connection(), 'connected');
    assert.deepEqual(
      ['initialize', 'app/subscribe', 'thread/resume', 'turn/start'].map(asked),
      [1, 1, 1, 1],
      'each reached the core once'
    );
  } finally {
    t.mock.timers.reset();
    boot.resetPairing();
    resetPage();
  }
});

const FAST_BYTES_PER_SECOND = 1_000_000;

/** A page connected over legs that are paced lines, with the app's router in front of it; its clock moves only by `pass`. `core` may
 *  answer a call in place of `answersOf`. */
async function pacedPage(t: test.TestContext, core: (asked: Asked) => unknown[] | undefined = () => undefined) {
  resetPage();
  const { bootPhone } = await import('./phone-boot.ts');
  const { createProtocolRouter } = await import('../../desktop/src/renderer/remote-shim-protocol.ts');
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: Date.UTC(2026, 11, 22, 4, 20, 45) });
  let mono = 1_000;
  const far = await pc({ resume: true, binaryRecords: true });
  const sockets: Socket[] = [];
  let rate = FAST_BYTES_PER_SECOND;
  let answered = 0;
  const shown = new Set<string>();
  /** All that can happen at this moment of the page's clock. */
  const turn = async (): Promise<void> => {
    await far.flow();
    await settle();
    if (answered === far.delivered.length) return;
    while (answered < far.delivered.length) {
      const asked = far.delivered[answered++] as Asked & { params?: { threadId?: string } };
      if (asked.method === 'thread/resume' && asked.params?.threadId) shown.add(asked.params.threadId);
      const frames =
        core(asked) ??
        (asked.method === 'thread/read'
          ? [{ id: asked.id, result: { text: randomBytes(150_000).toString('base64') } }]
          : answersOf(asked, 20, asked.params?.threadId, [...shown]));
      for (const frame of frames) await far.send(far.leg(), frame);
    }
    await turn();
  };
  const pass = async (ms: number, done: () => boolean = () => false): Promise<number> => {
    let passed = 0;
    for (; passed < ms && !done(); passed += 250) {
      mono += 250;
      t.mock.timers.tick(250);
      await turn();
    }
    return passed;
  };
  const line = (bytesPerSecond: number): void => {
    rate = bytesPerSecond;
    far.pace(sockets.at(-1)!, rate, () => mono);
  };

  const ctx = makeCtx(far.identity);
  const dial = (): Socket => {
    const socket = far.socket();
    sockets.push(socket);
    far.pace(socket, rate, () => mono);
    queueMicrotask(() => far.challenge(socket));
    return socket;
  };
  const boot = bootPhone(
    ctx,
    envOf(dial, () => mono)
  );
  const router = createProtocolRouter(
    [
      {
        group: 'reads',
        calls: {
          listHostDirectories: ([name], host) => host.client().call('thread/read', { threadId: name } as never),
          listProjectDir: (_, host) => host.client().call('thread/list', {} as never),
        },
      },
    ],
    {
      host: { ctx, client: () => boot.client()!, declareLane() {} } as never,
      started: boot.start,
      synced: boot.synced,
      appSynced: boot.appSynced,
      probe: boot.wakeProbe,
      silentSince: boot.silentSince,
      leg: boot.leg,
    }
  );
  const outcomes = new Map<string, string>();
  const watch = (name: string, call: Promise<unknown>): void => {
    outcomes.set(name, 'waiting');
    call.then(
      () => outcomes.set(name, 'answered'),
      (error: Error) => outcomes.set(name, error.message)
    );
  };
  const waiting = (): number => [...outcomes.values()].filter((outcome) => outcome === 'waiting').length;
  const failed = (): string[] =>
    [...outcomes].filter(([, outcome]) => !['waiting', 'answered'].includes(outcome)).map((entry) => entry.join(': '));
  t.after(() => {
    t.mock.timers.reset();
    boot.resetPairing();
    resetPage();
  });
  void boot.setVisibleSessions(['t1']).catch(() => undefined);
  await pass(10_000, () => connection() === 'connected');
  assert.equal(connection(), 'connected');
  return {
    boot,
    far,
    sockets,
    pass,
    line,
    large: (name: string) => watch(name, router.call('listHostDirectories', [name])),
    small: (name: string) => watch(name, router.call('listProjectDir', [name])),
    show: (threadIds: string[]) => watch('view', boot.setVisibleSessions(threadIds)),
    waiting,
    /** Every call so far was answered, each asked of the core once, all in one session. */
    allAnswered(legs: number): void {
      assert.deepEqual([failed(), waiting(), sockets.length], [[], 0, legs]);
      const asked = far.delivered as Asked[];
      const calls = asked.map(({ id }) => id).filter((id) => id !== undefined);
      assert.equal(new Set(calls).size, calls.length, 'nothing was asked twice');
      assert.equal(asked.filter(({ method }) => method === 'initialize').length, 1, 'one session');
    },
  };
}

test('a line that takes 5 s per frame keeps its leg: router and view calls are answered on the one they were sent on', async (t) => {
  const page = await pacedPage(t);
  page.line(REMOTE_TRANSPORT_MAX_MESSAGE_BYTES / 5);
  page.large('large 1');
  await page.pass(250);
  for (let n = 1; n <= 6; n += 1) {
    page.small(`small ${n}`);
    if (n === 3) page.show(['t1', 't2']);
    await page.pass(4_000);
  }
  await page.pass(60_000, () => page.waiting() === 0);
  page.allAnswered(1);

  // The line is quick again; then its leg dies without a close.
  page.line(FAST_BYTES_PER_SECOND);
  page.large('large 2');
  await page.pass(5_000, () => page.waiting() === 0);
  page.allAnswered(1);
  page.far.lose(page.sockets.at(-1)!);
  page.small('lost');
  const noticed = await page.pass(30_000, () => page.sockets.length === 2);
  assert.ok(noticed <= 8_000, `the dead leg was replaced after ${noticed} ms`);
  await page.pass(5_000, () => page.waiting() === 0);
  page.allAnswered(2);
});

test('two legs that die in a row under one call end neither the session nor the call', async (t) => {
  const page = await pacedPage(t);
  page.far.lose(page.sockets[0]!);
  page.small('asked once');
  await page.pass(30_000, () => page.sockets.length === 2 && page.far.carried(page.sockets.at(-1)!));
  page.far.lose(page.sockets.at(-1)!);
  await page.pass(60_000, () => page.waiting() === 0);
  // The leg that took the session up stays.
  await page.pass(10_000);
  page.allAnswered(3);
});

test('a call the page left waiting for longer than its deadline is answered on the leg of its return', async (t) => {
  const away = await pacedPage(t);
  page.navigator = { userAgent: 'Mozilla/5.0 (Linux; Android 14) MixdogApp/1.5.8' };
  away.far.lose(away.sockets[0]!);
  away.small('asked before the page left');
  doc.visibilityState = 'hidden';
  emit(documentListeners, 'visibilitychange');
  await away.pass(5_000, () => away.sockets[0]!.closes.length > 0);
  assert.deepEqual(away.sockets[0]!.closes, [[1000, 'background']]);
  assert.equal(away.boot.leg.live(), false);
  await away.pass(60_000);
  assert.equal(away.waiting(), 1);
  doc.visibilityState = 'visible';
  emit(documentListeners, 'visibilitychange');
  await away.pass(10_000, () => away.waiting() === 0);
  await away.pass(10_000);
  away.allAnswered(2);
  assert.equal(away.boot.leg.live(), true);
});

/** The page left with `t1` at 20 and is back while the core is at 30, over a line that takes 2 s per frame. `core` gives what the core
 *  writes when the page asks for the heads the `nth` time, out of its answer and what `t1` missed. */
async function backBehind(
  t: test.TestContext,
  core: (nth: number, answer: unknown, missed: unknown) => unknown[]
): Promise<Awaited<ReturnType<typeof pacedPage>> & { seq(): number | undefined; asked(method: string): number }> {
  let questions = 0;
  const missed = {
    method: 'thread/snapshot',
    params: {
      thread: { ...row('t1'), preview: randomBytes(REMOTE_TRANSPORT_MAX_MESSAGE_BYTES * 20).toString('base64') },
      items: [],
      state: { title: 'T' },
    },
    feed: { id: 't1', epoch: 'e1', seq: 30 },
  };
  const back = await pacedPage(t, ({ id, method }) => {
    if (method !== 'feed/heads') return undefined;
    const positions = [
      { epoch: 'e1', seq: 0 },
      { epoch: 'e1', seq: 30 },
    ];
    return core(++questions, { id, result: { feedIds: ['app', 't1'], positions } }, missed);
  });
  page.navigator = { userAgent: 'Mozilla/5.0 (Linux; Android 14) MixdogApp/1.5.8' };
  doc.visibilityState = 'hidden';
  emit(documentListeners, 'visibilitychange');
  await back.pass(5_000, () => back.sockets[0]!.closes.length > 0);
  assert.deepEqual(back.sockets[0]!.closes, [[1000, 'background']]);
  await back.pass(60_000);
  assert.equal(questions, 0);
  back.line(REMOTE_TRANSPORT_MAX_MESSAGE_BYTES / 2);
  doc.visibilityState = 'visible';
  emit(documentListeners, 'visibilitychange');
  return {
    ...back,
    seq: () => back.boot.client()!.store.thread('t1')?.feed.seq,
    asked: (method) => (back.far.delivered as Asked[]).filter((call) => call.method === method).length,
  };
}

for (const [order, first] of [
  ['behind the answer', (answer: unknown, missed: unknown) => [answer, missed]],
  ['ahead of it', (answer: unknown, missed: unknown) => [missed, answer]],
] as const) {
  test(`back while what it missed is still on its way, ${order}: the session is kept for as long as that takes`, async (t) => {
    const back = await backBehind(t, (nth, answer, missed) => (nth === 1 ? first(answer, missed) : [answer]));
    const took = await back.pass(120_000, () => back.seq() === 30);
    assert.ok(took > 30_000 && took < 60_000, `the conversation came after ${took} ms`);
    await back.pass(30_000);
    assert.deepEqual(back.sockets[1]!.closes, []);
    assert.equal(back.sockets.length, 2);
    assert.equal(connection(), 'connected');
    assert.deepEqual(['initialize', 'app/subscribe', 'thread/resume'].map(back.asked), [1, 1, 1], 'one session');
    await back.boot.synced();
  });
}

test('back on a leg that dies right after the answer that said what is owed: it is replaced within seconds, and the session kept', async (t) => {
  const back = await backBehind(t, (nth, answer, missed) => {
    // Nothing the core writes from the second question on, nor what is still on the line, reaches the page.
    if (nth === 2) back.far.lose(back.sockets[1]!);
    return nth === 1 ? [answer, missed] : [answer];
  });
  await back.pass(10_000, () => back.asked('feed/heads') === 2);
  const noticed = await back.pass(60_000, () => back.sockets.length === 3);
  assert.ok(noticed <= 8_000, `the dead leg was replaced after ${noticed} ms`);
  assert.deepEqual(back.sockets[1]!.closes, [[4000, 'wake probe unanswered']]);
  await back.pass(120_000, () => back.seq() === 30);
  await back.pass(30_000);
  assert.deepEqual([back.seq(), back.sockets.length, back.sockets[2]!.closes], [30, 3, []]);
  assert.equal(connection(), 'connected');
  assert.deepEqual(['initialize', 'app/subscribe', 'thread/resume'].map(back.asked), [1, 1, 1], 'one session');
});
