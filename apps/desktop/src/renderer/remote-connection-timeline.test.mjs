import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://relay.mixdog.test/' },
  expose: ['navigator'],
});

const { connectionTimeline, createConnectionTimeline, formatConnectionTimeline, installConnectionTimeline } =
  await import('./remote-connection-timeline.ts');

const WALL_START = Date.UTC(2026, 0, 1, 9, 0, 0);

/** A recorder on a monotonic clock the test sets (failing from its `failAt`-th read on), whose frames paint when the test says. */
function rig({ coldStart = null, failAt, frame } = {}) {
  let mono = 0;
  let reads = 0;
  let wall = WALL_START;
  const frames = [];
  const timeline = createConnectionTimeline(
    {
      now: () => {
        reads += 1;
        if (failAt !== undefined && reads >= failAt) throw new Error('clock failed');
        return mono;
      },
      wallNow: () => wall,
      frame: frame ?? ((callback) => void frames.push(callback)),
    },
    coldStart
  );
  return {
    timeline,
    frames,
    at: (ms) => {
      mono = ms;
    },
    moveWall: (ms) => {
      wall += ms;
    },
    paint: () => {
      for (const callback of frames.splice(0)) callback();
    },
  };
}

const steps = (record) => record.phases.map(({ phase, atMs, deltaMs }) => [phase, atMs, deltaMs]);

test('a cold start counts from navigation and is usable on the frame after the core confirmed and the cover hid', () => {
  const { timeline, frames, at, moveWall, paint } = rig({ coldStart: { mono: 120, wall: WALL_START } });
  at(130);
  timeline.begin('cold');
  at(150);
  timeline.dialing();
  timeline.created();
  at(240);
  timeline.encrypting();
  at(290);
  timeline.encrypting();
  at(300);
  timeline.encrypting();
  at(330);
  timeline.ready();
  at(400);
  timeline.initialized();
  moveWall(3_600_000);
  at(650);
  timeline.synced();
  assert.equal(frames.length, 0, 'the boot cover still hides the screen');
  at(780);
  timeline.coverHidden();
  at(796);
  paint();
  const [cold] = timeline.records();
  assert.deepEqual(steps(cold), [
    ['page-load', 120, 120],
    ['dial', 150, 30],
    ['open', 240, 90],
    ['challenge', 290, 50],
    ['e2ee-ready', 330, 40],
    ['initialize', 400, 70],
    ['synced', 650, 250],
    ['usable', 796, 146],
  ]);
  assert.equal(cold.endedReason, undefined);
  assert.equal(cold.totalMs, 796);
  assert.equal(cold.startedWallMs, WALL_START, 'the wall clock read with the monotonic one at the start, not since');
  const [header, ...lines] = formatConnectionTimeline(cold).split('\n');
  assert.match(header, /^cold · \d\d:\d\d:\d\d · total 796ms$/u);
  assert.deepEqual(
    lines.map((line) => line.trim().split(/\s+/u)),
    [
      ['page-load', '+120ms', '(120)'],
      ['dial', '+30ms', '(150)'],
      ['open', '+90ms', '(240)'],
      ['challenge', '+50ms', '(290)'],
      ['e2ee-ready', '+40ms', '(330)'],
      ['initialize', '+70ms', '(400)'],
      ['synced', '+250ms', '(650)'],
      ['usable', '+146ms', '(796)'],
    ],
    'a line per phase: its delta, then its time since the start'
  );
  assert.equal(new Set(lines.map((line) => line.indexOf('ms '))).size, 1, 'the deltas end in one column');
  assert.equal(new Set(lines.map((line) => line.length)).size, 1, 'the times since the start end in one column');
});

/** The fresh dial of one socket up to the core's confirmation, all at the clock's current reading. */
const connect = (timeline) => {
  timeline.dialing();
  timeline.created();
  timeline.encrypting();
  timeline.encrypting();
  timeline.ready();
  timeline.initialized();
  timeline.synced();
};

test('a socket suspended for the background is not the return’s: its late close neither ends nor retries the return', () => {
  const { timeline, at, paint } = rig();
  timeline.coverHidden();
  timeline.begin('cold');
  connect(timeline);
  paint();
  at(1_000);
  timeline.away('background');
  timeline.released();
  at(5_000);
  timeline.begin('return');
  at(5_010);
  timeline.closed('background', true);
  at(5_020);
  timeline.dialing();
  timeline.created();
  at(5_100);
  timeline.encrypting();
  at(5_140);
  timeline.encrypting();
  at(5_170);
  timeline.ready();
  at(5_220);
  timeline.initialized();
  at(5_320);
  timeline.synced();
  at(5_336);
  paint();
  const records = timeline.records();
  assert.deepEqual(
    records.map((record) => [record.path, record.endedReason]),
    [
      ['return', undefined],
      ['cold', undefined],
    ]
  );
  assert.equal(records[0].retries, 0);
  assert.deepEqual(steps(records[0]), [
    ['dial', 20, 20],
    ['open', 100, 80],
    ['challenge', 140, 40],
    ['e2ee-ready', 170, 30],
    ['initialize', 220, 50],
    ['synced', 320, 100],
    ['usable', 336, 16],
  ]);
});

test('the relay answering a kept socket’s probe is never the usable screen: only the core’s confirmation is', () => {
  const { timeline, frames, at, paint } = rig();
  timeline.coverHidden();
  timeline.begin('cold');
  connect(timeline);
  paint();
  at(10_000);
  timeline.begin('return');
  at(10_040);
  timeline.probeAnswered(true);
  assert.equal(frames.length, 0, 'a pong asks for no frame');
  assert.equal(timeline.records().length, 1, 'the return still waits for the core');
  at(10_200);
  timeline.synced();
  at(10_216);
  paint();
  const [returned] = timeline.records();
  assert.equal(returned.path, 'return');
  assert.deepEqual(steps(returned), [
    ['probe', 40, 40],
    ['synced', 200, 160],
    ['usable', 216, 16],
  ]);
});

test('a socket the wait dialed that ends is a retry, and a parked socket taken over is a reuse, not a dial', () => {
  const { timeline, at, paint } = rig();
  timeline.coverHidden();
  timeline.begin('redial', 'network changed');
  at(10);
  timeline.dialing();
  timeline.created();
  at(90);
  timeline.encrypting();
  at(300);
  timeline.closed('close 1006', true);
  at(800);
  timeline.dialing();
  at(840);
  timeline.encrypting();
  at(870);
  timeline.ready();
  at(900);
  timeline.initialized();
  at(950);
  timeline.synced();
  at(966);
  paint();
  const [redial] = timeline.records();
  assert.equal(timeline.records().length, 1, 'the close inside a running wait starts no other');
  assert.equal(redial.retries, 1);
  assert.equal(redial.retryReason, 'close 1006');
  assert.deepEqual(steps(redial), [
    ['reuse', 800, 800],
    ['challenge', 840, 40],
    ['e2ee-ready', 870, 30],
    ['initialize', 900, 30],
    ['synced', 950, 50],
    ['usable', 966, 16],
  ]);
  assert.match(formatConnectionTimeline(redial), /^redial \(network changed\) \[1 retry: close 1006\] · /u);

  // The usable socket drops while in use: that starts a redial, which ends with the pairing it served.
  at(2_000);
  timeline.closed('keepalive timed out', true);
  at(2_500);
  timeline.end('pairing lost');
  const [dropped] = timeline.records();
  assert.deepEqual(
    [dropped.path, dropped.reason, dropped.endedReason, dropped.totalMs],
    ['redial', 'keepalive timed out', 'pairing lost', 500]
  );
});

test('a clock or frame that fails at a later mark ends its wait with a reason, and no call throws', () => {
  const failing = rig({ failAt: 4 });
  assert.doesNotThrow(() => {
    failing.timeline.coverHidden();
    failing.timeline.begin('return');
    failing.timeline.dialing();
    failing.timeline.created();
    failing.timeline.encrypting();
    failing.timeline.encrypting();
    failing.timeline.ready();
    failing.timeline.initialized();
    failing.timeline.synced();
    failing.timeline.closed('close 1006', true);
    failing.timeline.away('background');
    failing.timeline.begin('redial', 'online');
    failing.timeline.end('closed');
  });
  assert.deepEqual(
    failing.timeline.records().map((record) => [record.path, record.endedReason, record.phases.map((e) => e.phase)]),
    [['return', 'recorder fault', ['dial', 'open']]]
  );

  const unframed = rig({
    frame: () => {
      throw new Error('no frames here');
    },
  });
  assert.doesNotThrow(() => {
    unframed.timeline.coverHidden();
    unframed.timeline.begin('return');
    unframed.timeline.dialing();
    unframed.timeline.initialized();
    unframed.timeline.synced();
  });
  assert.equal(unframed.timeline.records()[0]?.endedReason, 'recorder fault');
});

test('a record reaches subscribers after the call that made it, never inside it', async () => {
  const { timeline } = rig();
  let told = 0;
  timeline.subscribe(() => {
    told += 1;
  });
  timeline.begin('return');
  timeline.away('background');
  assert.equal(told, 0, 'nothing runs inside the connection’s own call');
  assert.equal(timeline.records().length, 1, 'the record is readable at once');
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(told, 1);
});

test('a probe with no check to follow ends a wait kept on a socket the core confirmed, but never one holding its own', () => {
  const { timeline, at, paint } = rig();
  timeline.begin('cold');
  connect(timeline);
  at(100);
  timeline.probeAnswered(false);
  assert.equal(timeline.records().length, 0, 'the cold start still waits for its cover, its confirmation in hand');
  timeline.coverHidden();
  paint();
  at(5_000);
  timeline.begin('return');
  at(5_030);
  timeline.probeAnswered(false);
  const [returned] = timeline.records();
  assert.deepEqual(
    [returned.path, returned.endedReason, steps(returned)],
    ['return', 'no check due', [['probe', 30, 30]]]
  );
});

test('a subscriber that throws keeps no other subscriber from being told', async () => {
  const { timeline } = rig();
  let told = 0;
  timeline.subscribe(() => {
    throw new Error('subscriber failed');
  });
  timeline.subscribe(() => {
    told += 1;
  });
  timeline.begin('return');
  timeline.away('background');
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(told, 1);
});

test('a second PC’s remote-host window, whose user agent drops Electron, has no recorder; a touch phone has one', () => {
  // A touch-screen PC: without the remote-window mark the surface counts as a touch device.
  const userAgent =
    'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36 MixdogDesktop/1';
  Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: userAgent });
  Object.defineProperty(window.navigator, 'maxTouchPoints', { configurable: true, value: 10 });
  window.matchMedia = (query) => ({ matches: query === '(pointer: coarse)' });
  window.mixdogRemoteWindow = { hostId: 'a', hostName: 'Home PC' };
  try {
    installConnectionTimeline();
    assert.equal(connectionTimeline(), null, 'nothing is made for the remote-host window');
  } finally {
    delete window.mixdogRemoteWindow;
  }
  installConnectionTimeline();
  assert.notEqual(connectionTimeline(), null, 'the same touch surface without the window’s mark records');
});
