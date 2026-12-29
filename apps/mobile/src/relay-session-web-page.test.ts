// The session to the PC as the phone's web pages see it (docs/remote-web-page.md §2, §5).
import assert from 'node:assert/strict';
import test from 'node:test';
import type { TransportWriter } from '../../../packages/protocol-client/src/index.ts';
import { webPageLane } from '../../desktop/src/renderer/remote-web-page-client.ts';
import { relayE2EEPairingMaterial } from '../../desktop/src/shared/remote-e2ee.ts';
import { encodeWebPageData } from '../../desktop/src/shared/remote-web-page.ts';
import { counted, pc, settle, type Socket } from './relay-pc-fixtures.ts';
import { RelaySession } from './relay-session.ts';

function phone(far: Awaited<ReturnType<typeof pc>>, sockets: Socket[]) {
  const messages = counted<unknown>();
  const resumes = counted<number>();
  let dials = 0;
  const ready = new Promise<TransportWriter>((resolve, reject) => {
    new RelaySession({
      state: { active: null, current: null, parked: null },
      deps: {
        pairing: () => relayE2EEPairingMaterial(far.identity),
        socketUrl: () => 'wss://relay.invalid/d/dev',
        createSocket: () => sockets[++dials] ?? assert.fail('no socket'),
        resumed: () => resumes.push(1),
        webrtc: { createPeer: () => assert.fail('no direct path'), visible: () => true, log: () => {} },
      },
      ws: sockets[0] ?? assert.fail('no socket'),
      url: 'wss://relay.invalid/d/dev',
      pairing: relayE2EEPairingMaterial(far.identity),
      reuse: null,
      sink: { frame: () => assert.fail('a parsed value'), message: (value) => messages.push(value), closed: () => {} },
      resolve,
      reject,
    });
  });
  return { ready, messages: messages.items, taken: resumes.reach };
}

const lane = () => [webPageLane.session !== null, webPageLane.offered, webPageLane.live];

test("a session's pages: offered with it, kept without a leg, resumed on the next, over with it", async (t) => {
  const far = await pc({ resume: true, binaryRecords: true, webPage: 1 });
  const first = far.socket();
  const second = far.socket();
  const me = phone(far, [first, second]);
  assert.deepEqual(lane(), [false, null, false]);
  far.challenge(first);
  const writer = await me.ready;
  t.after(() => writer.close(1000, 'done'));
  assert.deepEqual(lane(), [true, true, true]);
  const { session } = webPageLane;
  assert.ok(session);

  const heard = counted<unknown>();
  t.after(
    webPageLane.subscribe({
      changed: () => {},
      message: (message) => heard.push(message),
      data: (id, flags, bytes) => heard.push([id, flags, [...bytes]]),
    })
  );
  await far.send(first, { type: 'web-page', op: 'opened', page: 'p1' });
  await far.send(first, encodeWebPageData('w1', 0, Uint8Array.of(1, 2)));
  await heard.reach(2);
  assert.deepEqual(heard.items, [{ op: 'opened', page: 'p1' }, ['w1', 0, [1, 2]]]);
  assert.deepEqual(me.messages, [], 'the client is told nothing of them');
  void session.send({ type: 'web-page', op: 'cancel', id: 'w1' });
  await session.sendData('w1', 0, Uint8Array.of(3));
  await far.received(2);
  assert.deepEqual(far.delivered, [
    { type: 'web-page', op: 'cancel', id: 'w1' },
    encodeWebPageData('w1', 0, Uint8Array.of(3)),
  ]);

  first.onclose?.({ code: 1006, reason: '' });
  assert.deepEqual(lane(), [true, true, false]);
  await settle();
  far.challenge(second);
  await me.taken(1);
  assert.deepEqual(lane(), [true, true, true]);
  assert.equal(webPageLane.session, session, 'the same one');
  writer.close(1000, 'done');
  await settle();
  assert.deepEqual(lane(), [false, null, false]);
});

test('a PC that offers no pages, or none this phone reads them from, has none', async () => {
  for (const offer of [
    { resume: false, binaryRecords: true },
    { resume: false, binaryRecords: false, webPage: 1 },
  ]) {
    const far = await pc(offer);
    const socket = far.socket();
    const me = phone(far, [socket]);
    far.challenge(socket);
    const writer = await me.ready;
    assert.deepEqual(lane(), [true, false, true], JSON.stringify(offer));
    writer.close(1000, 'done');
    await settle();
  }
});
