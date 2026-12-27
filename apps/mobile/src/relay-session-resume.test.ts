// A kept transport session taken up on the phone's next relay leg (docs/remote-transport.md §5 "Resume").
import assert from 'node:assert/strict';
import test from 'node:test';
import type { TransportWriter } from '../../../packages/protocol-client/src/index.ts';
import { relayE2EEPairingMaterial } from '../../desktop/src/shared/remote-e2ee.ts';
import {
  decodeRemoteTransportMessage,
  REMOTE_TRANSPORT_PART_BYTES,
  REMOTE_TRANSPORT_PART_TAG,
  remoteTransportRecords,
} from '../../desktop/src/shared/remote-transport.ts';
import { createRelayConnector, type RelayConnectorDeps } from './relay-connector.ts';
import { counted, pc, settle, type Socket } from './relay-pc-fixtures.ts';
import { RelaySession, type ConnectorState } from './relay-session.ts';

/** A phone session over the sockets `sockets` hands out in turn, recording what it delivers and how it ends. */
function phone(far: Awaited<ReturnType<typeof pc>>, sockets: Socket[], now?: () => number) {
  const state: ConnectorState = { active: null, current: null, parked: null };
  const messages = counted<unknown>();
  /** What the session said each message took on the wire. */
  const sizes: Array<number | undefined> = [];
  const closed: Array<{ code: number; reason: string }> = [];
  const sinkClosed = counted<{ code: number; reason: string }>();
  const resumes = counted<number>();
  const legs: string[] = [];
  let dials = 0;
  const deps: RelayConnectorDeps = {
    pairing: () => relayE2EEPairingMaterial(far.identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => {
      dials += 1;
      const next = sockets[dials];
      if (!next) throw new Error('no socket');
      return next;
    },
    closed: (code, reason) => closed.push({ code, reason }),
    ...(now ? { now } : {}),
    kept: () => legs.push('held'),
    resumed: () => {
      legs.push('resumed');
      resumes.push(performance.now());
    },
    webrtc: {
      createPeer: () => {
        throw new Error('no direct path in this test');
      },
      visible: () => true,
      log: () => {},
    },
  };
  const ready = new Promise<TransportWriter>((resolve, reject) => {
    new RelaySession({
      state,
      deps,
      ws: sockets[0]!,
      url: 'wss://relay.invalid/d/dev',
      pairing: relayE2EEPairingMaterial(far.identity),
      reuse: null,
      sink: {
        frame: () => assert.fail('a parsed value is handed over as it is'),
        message: (value, bytes) => {
          sizes.push(bytes);
          messages.push(value);
        },
        closed: (code, reason) => sinkClosed.push({ code, reason }),
      },
      resolve,
      reject,
    });
  });
  return {
    state,
    ready,
    legs,
    messages: messages.items,
    sizes,
    /** Settles once `n` messages reached the client. */
    received: messages.reach,
    closed,
    sinkClosed: sinkClosed.items,
    /** Settles once the client sink saw the session close. */
    sinkEnded: () => sinkClosed.reach(1),
    resumed: () => resumes.items.length,
    /** Settles once the session was taken up on a new leg. */
    taken: (count = 1) => resumes.reach(count),
    resumedAt: () => resumes.items[0] ?? 0,
    dials: () => dials,
  };
}

/** A connector whose session is open on the first of `sockets`, which it dials in turn; the page is in front while `page.visible`. */
async function connected(far: Awaited<ReturnType<typeof pc>>, sockets: Socket[], now?: () => number) {
  const page = { visible: true, dials: 0 };
  const resumes = counted<number>();
  const messages = counted<unknown>();
  const closes: Array<{ code: number; reason: string }> = [];
  const connector = createRelayConnector({
    pairing: () => relayE2EEPairingMaterial(far.identity),
    socketUrl: () => 'wss://relay.invalid/d/dev',
    createSocket: () => {
      const next = sockets[page.dials++];
      if (!next) throw new Error('no socket');
      return next;
    },
    resumed: () => resumes.push(1),
    visible: () => page.visible,
    ...(now ? { now } : {}),
    webrtc: {
      createPeer: () => {
        throw new Error('no direct path in this test');
      },
      visible: () => page.visible,
      log: () => {},
    },
  });
  const opening = connector.open({} as never, {
    frame: () => assert.fail('a parsed value is handed over as it is'),
    message: (value) => messages.push(value),
    closed: (code, reason) => closes.push({ code, reason }),
  });
  await settle();
  far.challenge(sockets[0]!);
  const writer = await opening;
  /** `taken`, `received`: settle once the session was taken up `n` times, or `n` messages reached the client. */
  return { page, connector, writer, closes, taken: resumes.reach, received: messages.reach };
}

const request = (id: number) => JSON.stringify({ id, method: 'thread/list', params: {} });

test('each foreground leg loss holds the session again before the next resume', async (t) => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const third = far.socket();
  const me = phone(far, [first, second, third]);
  far.challenge(first);
  const writer = await me.ready;
  t.after(() => writer.close(1000, 'done'));
  first.onclose?.({ code: 1006, reason: '' });
  assert.deepEqual(me.legs, ['held']);
  far.challenge(second);
  await me.taken();
  second.onclose?.({ code: 1006, reason: '' });
  assert.deepEqual(me.legs, ['held', 'resumed', 'held']);
  far.challenge(third);
  await me.taken(2);
  await far.send(third, { method: 'item/completed', params: { n: 3 } });
  await me.received(1);
  assert.deepEqual(me.legs, ['held', 'resumed', 'held', 'resumed']);
});

test('a lost leg of a resumable session is taken up on the next leg with one proof: no hello, no close, each message once', async (t) => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  const dialedAt = performance.now();
  far.challenge(first);
  const writer = await me.ready;
  const handshake = {
    ms: performance.now() - dialedAt,
    up: first.bytes(),
    down: far.written(first),
    words: first.sent.length,
  };
  await far.send(first, { method: 'item/completed', params: { n: 1 } });
  writer.send(request(1));
  await me.received(1);
  await far.received(1);
  await handled(far);
  assert.deepEqual(me.messages, [{ method: 'item/completed', params: { n: 1 } }]);
  assert.deepEqual(far.delivered, [JSON.parse(request(1))]);
  const fullBytes = first.bytes();

  // The network drops the leg: the client sees nothing, the next leg is dialed at once, and a send waits in the stream.
  first.onclose?.({ code: 1006, reason: '' });
  writer.send(request(2));
  await settle();
  assert.equal(me.dials(), 1, 'the next leg was dialed');
  assert.deepEqual([me.closed, me.sinkClosed], [[], []], 'the client saw no close');
  assert.equal(second.sent.length, 0, 'nothing goes on a leg before the PC proved the session');

  const redialedAt = performance.now();
  far.challenge(second);
  await me.taken();
  await far.settled();
  assert.equal(me.resumed(), 1);
  const proof = second.sent.filter((d): d is string => typeof d === 'string');
  const resume = {
    ms: me.resumedAt() - redialedAt,
    up: proof.reduce((n, d) => n + new TextEncoder().encode(d).byteLength, 0),
    down: far.written(second),
    words: proof.length,
  };
  // The E2EE leg alone: a full handshake is followed by the client's initialize, subscriptions and snapshots, a resume by nothing.
  t.diagnostic(`full handshake: ${JSON.stringify(handshake)}; resume: ${JSON.stringify(resume)}`);
  assert.ok(
    resume.up + resume.down < handshake.up + handshake.down,
    'the resume costs less than the handshake it replaces'
  );
  const words = second.words();
  assert.deepEqual(
    words.map((w) => w.type),
    ['e2ee-resume'],
    'one proof, no hello'
  );
  // The PC retransmits what the phone already has, then what it sent during the gap.
  far.resend(second, 1);
  await far.send(second, { method: 'item/completed', params: { n: 2 } });
  await me.received(2);
  await far.received(2);
  await handled(far);
  assert.deepEqual(me.messages, [
    { method: 'item/completed', params: { n: 1 } },
    { method: 'item/completed', params: { n: 2 } },
  ]);
  assert.deepEqual(far.delivered, [JSON.parse(request(1)), JSON.parse(request(2))], 'the send of the gap arrived once');
  const resumeWord = typeof second.sent[0] === 'string' ? new TextEncoder().encode(second.sent[0]).byteLength : 0;
  assert.ok(
    resumeWord < 400,
    `the resume costs one small word (${resumeWord} bytes; the handshake leg wrote ${fullBytes})`
  );
  writer.close(1000, 'done');
});

test('an older PC that offers no resume: the lost leg ends the session as before', async () => {
  // A 1.5.5 PC: the transport, with neither the resume nor binary records.
  const far = await pc({ resume: false, binaryRecords: false });
  const first = far.socket();
  const me = phone(far, [first]);
  far.challenge(first);
  await me.ready;
  first.onclose?.({ code: 1006, reason: '' });
  await settle();
  assert.equal(me.dials(), 0, 'no resume dial');
  assert.deepEqual(me.sinkClosed, [{ code: 1006, reason: '' }], 'the client reconnects as it always did');
});

test('a resume the PC refuses (past its window, or it restarted) hands the leg over for a full handshake', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  far.challenge(first);
  await me.ready;
  first.onclose?.({ code: 1006, reason: '' });
  far.answer('refused');
  far.challenge(second);
  await me.sinkEnded();
  await far.settled();
  assert.equal(me.resumed(), 0);
  assert.equal(me.sinkClosed.length, 1, 'the session ends and the client reconnects');
  assert.equal(me.state.parked?.ws, second, 'the leg waits for the next connection');
  assert.equal(me.state.parked?.inbox.length, 1, 'with its challenge, answered by a full hello');
  assert.ok(!second.sent.some((d) => typeof d !== 'string'), 'no record went on the refused leg');
});

test('an answer that does not prove the session (a relay replaying the phone its own proof) takes nothing up', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  far.challenge(first);
  const writer = await me.ready;
  first.onclose?.({ code: 1006, reason: '' });
  writer.send(request(2));
  far.answer('forged');
  far.challenge(second);
  await me.sinkEnded();
  await far.settled();
  assert.equal(me.resumed(), 0);
  assert.equal(me.sinkClosed.length, 1, 'the session ends');
  assert.equal(me.state.parked, null, 'the unproven leg is not handed over');
  assert.ok(second.closes.length > 0, 'and is closed');
  assert.ok(!second.sent.some((d) => typeof d !== 'string'), 'no record of the session went on it');
});

/** The application records (not controls) the phone wrote on `socket`. */
const appRecords = (socket: Socket): number =>
  socket.sent.filter((d) => typeof d !== 'string' && decodeRemoteTransportMessage(d).kind !== 'control').length;

/** Writes `text` and settles once its frame left the phone. */
function sent(writer: TransportWriter, text: string): Promise<void> {
  let left: Promise<void> | undefined;
  writer.send(text, (receipt) => {
    left = receipt;
  });
  assert.ok(left, 'a request is told when it left');
  return left;
}

/** Until the PC and the phone have handled all that reached them. */
async function handled(far: Awaited<ReturnType<typeof pc>>): Promise<void> {
  await far.settled();
  await settle();
}

test('a record the dying leg lost is sent again on the resumed leg, once; one the PC acknowledged is not', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  far.challenge(first);
  const writer = await me.ready;
  writer.send(request(1));
  await far.received(1);
  await handled(far);
  assert.deepEqual(far.delivered, [JSON.parse(request(1))], 'request 1 arrived and was acknowledged');

  // The leg dies with request 2 written to it: the relay never forwards it, and then the socket ends.
  far.lose(first);
  await sent(writer, request(2));
  await handled(far);
  assert.equal(appRecords(first), 2, 'request 2 left on the dying leg');
  assert.deepEqual(far.delivered, [JSON.parse(request(1))], 'and was lost');
  first.onclose?.({ code: 1006, reason: '' });
  far.challenge(second);
  await me.taken();
  await far.received(2);
  await handled(far);
  assert.deepEqual([me.closed, me.sinkClosed], [[], []], 'the client saw no close');
  assert.deepEqual(far.delivered, [JSON.parse(request(1)), JSON.parse(request(2))], 'the lost record arrived, once');
  assert.equal(appRecords(second), 1, 'only the unacknowledged record was sent again');
  writer.close(1000, 'done');
});

test('a large message cut off mid-assembly by the lost leg is completed on the resumed leg and delivered once', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  far.challenge(first);
  const writer = await me.ready;
  // Over one record's plaintext (1 MiB): sent as binary parts, which the phone's part assembler gathers.
  const large = { method: 'item/completed', params: { text: 'x'.repeat(5 * REMOTE_TRANSPORT_PART_BYTES) } };
  const { records } = remoteTransportRecords(large);
  assert.ok(records.length > 2, `the message spans more binary parts (${records.length}) than arrive`);
  assert.ok(
    records.every((record) => record[0] === REMOTE_TRANSPORT_PART_TAG),
    'each record is a binary part'
  );
  // Only its first two parts reach the phone before the leg dies: the part assembler holds them, partly filled.
  await far.send(first, large, { records: 2 });
  while (me.state.active!.diagnostics().receiver.deliveredThrough < 3) await new Promise((r) => setImmediate(r));
  assert.deepEqual(me.messages, [], 'nothing delivered from a message still assembling');
  first.onclose?.({ code: 1006, reason: '' });
  far.challenge(second);
  await me.taken();
  // The PC sends again what the phone has not acknowledged: the whole message, the parts it has included.
  far.resend(second, 1);
  await me.received(1);
  await handled(far);
  assert.deepEqual(me.messages, [large], 'the message assembled across both legs, once');
  assert.deepEqual(me.sinkClosed, []);
  writer.close(1000, 'done');
});

/** The page's timers and the session's clock, moved together and only by `pass`; what the crypto still owes is done between steps. */
function clockOf(t: test.TestContext) {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  let mono = 1_000;
  return {
    now: () => mono,
    pass: async (ms: number): Promise<void> => {
      for (let left = ms; left > 0; left -= 250) {
        mono += 250;
        t.mock.timers.tick(250);
        await settle();
      }
    },
  };
}

/** An answer the line carries in several frames, however well it is packed. */
const bulk = (id: number) => ({
  id,
  result: { text: Array.from({ length: 6_000 }, () => crypto.randomUUID()).join('') },
});
const pings = (socket: Socket): number => socket.words().filter((word) => word.ping === 1).length;

test('a leg that goes silent under a request is replaced within seconds; an idle one is left to the keepalive', async (t) => {
  const clock = clockOf(t);
  const far = await pc({ resume: true, binaryRecords: true });
  const [first, second] = [far.socket(), far.socket()];
  const me = phone(far, [first, second], clock.now);
  far.challenge(first);
  const writer = await me.ready;
  t.after(() => writer.close(1000, 'done'));
  await clock.pass(15_000);
  assert.deepEqual([pings(first), me.dials()], [0, 0], 'nothing is asked: a quiet leg is no fault');

  // One request answered, so the leg spoke after the next was sent; then it dies with that one's answer on it.
  writer.send(request(1));
  writer.send(request(2));
  await far.received(2);
  await far.send(first, { id: 1, result: {} });
  await me.received(1);
  far.lose(first);
  await far.send(first, { id: 2, result: {} }, 0);
  await clock.pass(8_000);
  assert.equal(pings(first), 1, 'the leg was asked once whether it is alive');
  assert.equal(me.dials(), 1, 'and replaced when it was not');
  far.challenge(second);
  await me.taken();
  far.resend(second, 2);
  await me.received(2);
  await handled(far);
  assert.deepEqual(me.messages, [
    { id: 1, result: {} },
    { id: 2, result: {} },
  ]);
  assert.deepEqual(far.delivered, [JSON.parse(request(1)), JSON.parse(request(2))], 'nothing was asked twice');
  assert.deepEqual(me.sinkClosed, [], 'the client saw no close');
});

test('a slow line keeps its leg: a frame that takes 7 s to arrive proves it, with the pong still queued behind', async (t) => {
  const clock = clockOf(t);
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const me = phone(far, [first], clock.now);
  far.challenge(first);
  const writer = await me.ready;
  t.after(() => writer.close(1000, 'done'));
  writer.send(request(1));
  await far.received(1);
  await far.send(first, bulk(1), 0);
  const frames = far.records(1);
  assert.ok(frames > 2, `${frames} frames`);
  for (let nth = 0; nth < frames; nth += 1) {
    await clock.pass(7_000);
    far.carry(first, 1, nth);
  }
  await me.received(1);
  assert.deepEqual([me.dials(), first.closes], [0, []], 'the answer crossed on the leg it began on');
});

test('back in front, a dead leg is replaced in the pong’s time, whatever came just before the page left and however many were silent', async (t) => {
  const clock = clockOf(t);
  const far = await pc({ resume: true, binaryRecords: true });
  const sockets = [far.socket(), far.socket(), far.socket(), far.socket()];
  const { page, connector, writer, closes, taken } = await connected(far, sockets, clock.now);
  t.after(() => writer.close(1000, 'done'));
  const leave = (): void => {
    page.visible = false;
    connector.hidden();
    page.visible = true;
    connector.wake();
  };

  writer.send(request(1));
  await far.received(1);
  await far.send(sockets[0]!, { method: 'item/completed', params: {} });
  leave();
  await clock.pass(2_500);
  assert.equal(page.dials, 2, 'replaced, though a frame came the moment before');

  // The next leg dies while the call waits in front: the one after it is given longer, until the page leaves again.
  far.challenge(sockets[1]!);
  await taken(1);
  await clock.pass(8_000);
  assert.equal(page.dials, 3);
  far.challenge(sockets[2]!);
  await taken(2);
  leave();
  sockets[2]!.onmessage?.({ data: '{"pong":1}' });
  await clock.pass(8_000);
  assert.equal(page.dials, 4, 'silence after a return is judged as the first was');
  assert.deepEqual(closes, [], 'the client saw no close');
});

for (const code of [4003, 4005]) {
  test(`the PC revoking the pairing while the session is kept (${code}) ends it with that close, as 1.5.5 does`, async () => {
    const far = await pc({ resume: true, binaryRecords: true });
    const first = far.socket();
    const second = far.socket();
    const me = phone(far, [first, second]);
    far.challenge(first);
    await me.ready;
    first.onclose?.({ code: 1006, reason: '' });
    await settle();
    assert.equal(me.dials(), 1, 'the kept session dialed its next leg');
    second.onclose?.({ code, reason: 'revoked' });
    await settle();
    assert.deepEqual(me.closed, [{ code, reason: 'revoked' }], 'the classifier is told the real close');
    assert.deepEqual(me.sinkClosed, [{ code, reason: 'revoked' }]);
  });
}

test('a resume leg the network drops ends the session quietly, as a lost connection', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  far.challenge(first);
  await me.ready;
  first.onclose?.({ code: 1006, reason: '' });
  await settle();
  second.onclose?.({ code: 1006, reason: '' });
  await settle();
  assert.deepEqual(me.sinkClosed, [{ code: 1000, reason: 'resume failed' }]);
});

test('a wake that comes while the suspension is still completing ends with the kept session carried again', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const sockets = [far.socket(), far.socket()];
  const [first, second] = sockets as [Socket, Socket];
  const { page, connector, writer, closes, taken } = await connected(far, sockets);

  // The page goes to the background with a send still sealing, and comes back before the suspension that waits for it ends.
  writer.send(request(1));
  page.visible = false;
  connector.hidden();
  connector.suspend();
  page.visible = true;
  connector.wake();
  assert.equal(first.closes.length, 0, 'the suspension was still completing');
  // The suspension ends by keeping the session and closing its leg.
  await first.closing;
  assert.equal(page.dials, 2, 'the kept session dialed its next leg');
  far.challenge(second);
  await taken(1);
  assert.deepEqual(closes, [], 'the client saw no close');
  writer.send(request(2));
  await far.received(2);
  await handled(far);
  assert.deepEqual(far.delivered, [JSON.parse(request(1)), JSON.parse(request(2))]);
  writer.close(1000, 'done');
});

test('a leg the network drops while the suspension is still completing keeps the session for the wake', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const sockets = [far.socket(), far.socket()];
  const [first, second] = sockets as [Socket, Socket];
  const { page, connector, writer, closes, taken } = await connected(far, sockets);

  // The page goes to the background with a send still sealing, and the network drops the leg before the suspension ends.
  writer.send(request(1));
  page.visible = false;
  connector.hidden();
  connector.suspend();
  first.onclose?.({ code: 1006, reason: '' });
  await settle();
  assert.deepEqual(closes, [], 'the suspension left the kept session alone');
  assert.equal(page.dials, 1, 'a hidden page dials no leg');
  page.visible = true;
  connector.wake();
  await settle();
  assert.equal(page.dials, 2, 'the wake dialed the kept session its next leg');
  far.challenge(second);
  await taken(1);
  assert.deepEqual(closes, [], 'the client saw no close');
  writer.send(request(2));
  await far.received(2);
  await handled(far);
  assert.deepEqual(far.delivered, [JSON.parse(request(1)), JSON.parse(request(2))]);
  writer.close(1000, 'done');
});

test('a network change during a resume dial drops that dial and resumes on the new network at once', async () => {
  const far = await pc({ resume: true, binaryRecords: true });
  const sockets = [far.socket(), far.socket(), far.socket()];
  const [first, wifi, cellular] = sockets as [Socket, Socket, Socket];
  const { page, connector, writer, closes, taken } = await connected(far, sockets);

  first.onclose?.({ code: 1006, reason: '' });
  await settle();
  assert.equal(page.dials, 2, 'the kept session is resuming on the old network');
  assert.equal(connector.wake({ force: true, recycle: 'network changed' }), false);
  assert.equal(wifi.closes.length, 1, 'the dial on the old network was dropped');
  assert.equal(page.dials, 3, 'the next leg was dialed at once, once');
  far.challenge(cellular);
  await taken(1);
  assert.deepEqual(closes, [], 'the client saw no close');
  writer.send(request(1));
  await far.received(1);
  await handled(far);
  writer.close(1000, 'done');
});
