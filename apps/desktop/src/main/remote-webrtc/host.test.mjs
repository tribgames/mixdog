import assert from 'node:assert/strict';
import test from 'node:test';

import { REMOTE_WEBRTC_VERSION } from '../../shared/remote-webrtc.ts';
import { createRemoteWebrtcHost } from './host.ts';

const HEX = Array.from({ length: 32 }, () => 'AB').join(':');
const SDP = `v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\na=fingerprint:sha-256 ${HEX}\r\n`;
const TURN = [{ urls: ['turn:t.example:3478'], username: 'u', credential: 'p' }];
const geometry = {
  generation: 1,
  cssWidth: 400,
  cssHeight: 300,
  deviceScaleFactor: 1,
  pixelWidth: 400,
  pixelHeight: 300,
};

test('a newer screen start gets a fresh viewer after failure without stopping capture', async () => {
  const screen = { kind: 'screen', screenId: '1' };
  const commands = [];
  const signals = [];
  let emit;
  let stopped = 0;
  let released = 0;
  const host = createRemoteWebrtcHost({
    sender: {
      send: (command) => commands.push(command),
      onEvent: (listener) => {
        emit = listener;
      },
      release: () => {
        released += 1;
      },
    },
    sendSignal: async (_client, signal) => signals.push(signal),
    sources: () => ({
      source: screen,
      start() {},
      stop: () => {
        stopped += 1;
      },
      page: () => ({ documentId: null, geometry }),
      dispatch: async () => {},
      capturePlan: () => ({ sourceId: 'screen:1:0', width: 400, height: 300, maxFrameRate: 30 }),
    }),
    report() {},
  });
  const ready = (viewerAttempt) =>
    host.signal('c1', { v: 1, source: screen, type: 'ready', receiveCodecs: ['video/VP8'], viewerAttempt }, []);
  const opens = () => commands.filter(({ type }) => type === 'open');
  await ready(1);
  emit({ type: 'failed', connectionId: opens()[0].connectionId, reason: 'ice-failed' });
  await ready(1);
  assert.equal(opens().length, 1, 'retransmission honors cooldown');
  await ready(2);
  assert.equal(opens().length, 2);
  const { connectionId } = opens()[1];
  emit({ type: 'offer', connectionId, sdp: SDP });
  assert.equal(
    signals.find((signal) => signal.type === 'offer' && signal.connectionId === connectionId)?.generation,
    1
  );
  assert.equal(stopped, 0);
  assert.equal(released, 0);
  assert.equal(commands.filter(({ type }) => type === 'source-capture').length, 1);
  host.dispose();
});

test('a sender crash resets each source’s track; the next connection sets up the selected path first', async () => {
  const screen = { kind: 'screen', screenId: '1' };
  const commands = [];
  let emit = () => {};
  const plan = { sourceId: 'screen:1:0', width: 400, height: 300, maxFrameRate: 30 };
  const host = createRemoteWebrtcHost({
    sender: { send: (command) => commands.push(command), release() {}, onEvent: (listener) => (emit = listener) },
    sendSignal: () => Promise.resolve(),
    sources: () => ({
      source: screen,
      start() {},
      stop() {},
      page: () => ({ documentId: null, geometry }),
      dispatch: async () => {},
      capturePlan: () => plan,
    }),
    report: () => {},
  });
  const ready = { v: REMOTE_WEBRTC_VERSION, source: screen, type: 'ready', receiveCodecs: ['video/VP8'] };
  const setup = () =>
    commands
      .filter((command) => ['source-capture', 'source-draw', 'open'].includes(command.type))
      .map((command) => command.type);
  const reopen = async () => {
    // The crash failed the connection; the phone's viewer leaves and comes back.
    host.viewerLeft('c1', 'screen:1');
    await host.signal('c1', ready, TURN);
  };
  await host.signal('c1', ready, TURN);
  assert.deepEqual(setup(), ['source-capture', 'open']);

  // The renderer dies, its tracks with it: the capture is opened again first.
  emit(null);
  await reopen();
  assert.deepEqual(setup(), ['source-capture', 'open', 'source-capture', 'open']);

  // On the drawn path when it dies: the drawn track again, not the capture.
  host.drawnTrack('screen:1', true);
  emit(null);
  commands.length = 0;
  await reopen();
  assert.deepEqual(setup(), ['source-draw', 'open']);
});
