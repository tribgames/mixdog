import assert from 'node:assert/strict';
import test from 'node:test';

import { REMOTE_BROWSER_FRAME_EVENT } from '../shared/remote-browser.ts';
import { createBrowserRemoteStreams } from './remote-browser-streams.ts';

const SIZE = { maxWidth: 800, maxHeight: 600 };
const frame = (seq, extra = {}) => ({
  sessionId: 's',
  seq,
  frameId: `rbf_${seq}`,
  documentId: 'p1:1',
  url: 'https://a.test/',
  title: 't',
  loading: false,
  canGoBack: false,
  canGoForward: false,
  width: 10,
  height: 10,
  viewportWidth: 10,
  viewportHeight: 10,
  image: { mimeType: 'image/jpeg', data: `img${seq}` },
  ...extra,
});

function fixture(t) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const sent = [];
  const requests = [];
  const live = new Set(['c1', 'c2']);
  const streams = createBrowserRemoteStreams({
    isLive: (id) => live.has(id),
    send: async (id, message) => {
      sent.push([id, message]);
    },
    request: async (sessionId, options) => {
      requests.push([sessionId, options]);
    },
  });
  return { streams, sent, requests, live };
}

test('a client gets one frame in flight; the newest replaces superseded ones after its ack', (t) => {
  const f = fixture(t);
  f.streams.subscribe('c1', 's', SIZE);
  f.streams.publish(frame(1));
  f.streams.publish(frame(2));
  f.streams.publish(frame(3));
  assert.deepEqual(
    f.sent.map(([id, m]) => [id, m.event, m.payload.seq]),
    [['c1', REMOTE_BROWSER_FRAME_EVENT, 1]]
  );
  f.streams.acknowledge('c1', 's', 99);
  assert.equal(f.sent.length, 1, 'an unrelated ack releases nothing');
  f.streams.acknowledge('c1', 's', 1);
  assert.deepEqual(
    f.sent.map(([, m]) => m.payload.seq),
    [1, 3],
    'frame 2 was dropped'
  );
  f.streams.acknowledge('c1', 's', 3);
  assert.equal(f.sent.length, 2, 'nothing newer to send');
});

test('an unacknowledged frame is superseded after 1.5s', (t) => {
  const f = fixture(t);
  f.streams.subscribe('c1', 's', SIZE);
  f.streams.publish(frame(1));
  f.streams.publish(frame(2));
  t.mock.timers.tick(1_499);
  assert.equal(f.sent.length, 1);
  t.mock.timers.tick(1);
  assert.deepEqual(
    f.sent.map(([, m]) => m.payload.seq),
    [1, 2]
  );
});

test('a subscription not renewed for 4s lapses, and a disconnected client is dropped', (t) => {
  const f = fixture(t);
  f.streams.subscribe('c1', 's', SIZE);
  t.mock.timers.tick(3_000);
  f.streams.subscribe('c1', 's', SIZE);
  t.mock.timers.tick(3_000);
  assert.notEqual(f.requests.at(-1)[1], null);
  t.mock.timers.tick(1_000);
  assert.deepEqual(f.requests.at(-1), ['s', null]);
  f.streams.subscribe('c2', 's', SIZE);
  f.live.delete('c2');
  f.streams.publish(frame(1));
  assert.equal(f.sent.length, 0);
  assert.deepEqual(f.requests.at(-1), ['s', null]);
});
