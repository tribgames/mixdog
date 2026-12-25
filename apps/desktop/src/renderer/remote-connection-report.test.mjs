import assert from 'node:assert/strict';
import test from 'node:test';

import { pageSource, reportConnectionTimings } from './remote-connection-report.ts';
import { createConnectionTimeline } from './remote-connection-timeline.ts';
import { adapter } from './remote-protocol-screen.ts';
import { createRemoteCallQueue } from './remote-protocol-queue.ts';

const NAVIGATION = Date.UTC(2026, 0, 1, 9, 0, 0);

/** A page's recorder and its reports on one clock, the PC's log as the adapter's notifications reach it. */
function rig({ launch = null, platform = 'android', appVersion = '0.1.60' } = {}) {
  let now = 120;
  let live = true;
  const frames = [];
  const sent = [];
  let launchAsks = 0;
  const timeline = createConnectionTimeline(
    { now: () => now, wallNow: () => NAVIGATION + now, frame: (callback) => void frames.push(callback) },
    { mono: 120, wall: NAVIGATION + 120 }
  );
  const host = { client: () => ({ notify: (method, params) => sent.push({ method, params }) }) };
  reportConnectionTimings(timeline, {
    platform,
    appVersion,
    pageVersion: '1.5.9',
    launchTimes: async () => {
      launchAsks += 1;
      if (launch instanceof Error) throw launch;
      return launch;
    },
    live: () => live,
    send: (text) => adapter.fires.reportConnectionTimeline([text], host),
  });
  const connect = () => {
    timeline.dialing();
    timeline.created();
    timeline.encrypting();
    timeline.encrypting();
    timeline.ready();
    timeline.initialized();
    timeline.synced();
  };
  return {
    timeline,
    connect,
    sent,
    lines: () => sent.map(({ params }) => params.text),
    launchAsks: () => launchAsks,
    at: (ms) => (now = ms),
    setLive: (value) => (live = value),
    paint: () => {
      for (const frame of frames.splice(0)) frame();
    },
    settle: async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
      await new Promise((resolve) => setImmediate(resolve));
    },
  };
}

test('a cold start is one line with the launch before the page, the phases and the first conversation', async () => {
  const page = rig({ launch: { processStartedAt: NAVIGATION - 900, pickerLeftAt: NAVIGATION - 40 } });
  page.timeline.begin('cold');
  page.at(300);
  page.connect();
  page.timeline.coverHidden(true);
  page.at(320);
  page.paint();
  await page.settle();
  assert.deepEqual(page.sent, [], 'usable, its conversation still to paint');
  page.at(450);
  page.timeline.conversationPainted();
  await page.settle();
  assert.deepEqual(page.sent, [
    {
      method: 'remote/connectionTimeline',
      params: {
        text:
          'start=cold platform=android app=0.1.60 page=1.5.9 from=unknown total=320 process@-900 picker-left@-40' +
          ' page-load@120 dial@300 open@300 challenge@300 e2ee-ready@300 initialize@300 synced@300 usable@320 painted@450',
      },
    },
  ]);
  page.timeline.conversationPainted();
  await page.settle();
  assert.equal(page.sent.length, 1);
});

test('each return is one line of its own; a redial and a wait that never finished are none', async () => {
  const page = rig();
  page.timeline.coverHidden();
  page.timeline.begin('cold');
  page.connect();
  page.paint();
  page.at(5_000);
  page.timeline.begin('return');
  page.timeline.probeAnswered(false);
  page.at(9_000);
  page.timeline.begin('return');
  page.timeline.away('background');
  page.timeline.closed('close 1006', false);
  page.timeline.begin('redial', 'online');
  page.connect();
  page.paint();
  await page.settle();
  assert.deepEqual(
    page.lines().map((line) => line.split(' ')[0]),
    ['start=cold', 'start=return']
  );
  assert.match(page.lines()[1], / total=0 end=no-check-due probe@0$/u);
  assert.doesNotMatch(page.lines()[1], /from=|process@|painted@/u);
  assert.equal(page.launchAsks(), 1);
});

test('a line the link cannot carry waits for the next finished wait and is sent once', async () => {
  const page = rig();
  page.timeline.coverHidden();
  page.timeline.begin('cold');
  page.connect();
  page.paint();
  page.setLive(false);
  await page.settle();
  assert.deepEqual(page.sent, []);
  assert.equal(page.launchAsks(), 0);
  page.setLive(true);
  page.at(5_000);
  page.timeline.begin('return');
  page.timeline.probeAnswered(false);
  await page.settle();
  assert.deepEqual(
    page.lines().map((line) => line.split(' ')[0]),
    ['start=cold', 'start=return']
  );
});

test('a core that knows only `text` keeps every field, whatever the shell or an end says', async () => {
  const page = rig({
    launch: new Error('Native bridge did not answer.'),
    platform: 'an droid',
    appVersion: '1.0 (é) <b>',
  });
  page.timeline.coverHidden();
  page.timeline.begin('cold');
  page.timeline.dialing();
  page.timeline.created();
  page.timeline.closed('close 1006', true);
  page.connect();
  page.paint();
  await page.settle();
  const [{ params }] = page.sent;
  assert.deepEqual(Object.keys(params), ['text']);
  // What native/core/crates/mixdog-core-domains/src/notify/timeline.rs keeps.
  assert.match(params.text, /^[\w=@:. -]{1,1500}$/u);
  assert.match(params.text, / retries=1 retry=close-1006 /u);
  assert.doesNotMatch(params.text, /process@/u);
});

test('the page says whether it came from the device', (t) => {
  const entries = (value) => t.mock.method(performance, 'getEntriesByType', () => value);
  for (const [value, source] of [
    [[{ serverTiming: [{ name: 'mixdog-stored' }] }], 'cache'],
    [[{ serverTiming: [] }], 'network'],
    [[{}], 'unknown'],
    [[], 'unknown'],
  ]) {
    const mock = entries(value);
    assert.equal(pageSource(), source);
    mock.mock.restore();
  }
});

test('the line holds no read that is asked after it', async () => {
  const queue = createRemoteCallQueue();
  const order = [];
  let release;
  const slow = queue.run('listProjects', () => new Promise((resolve) => (release = resolve)));
  const line = queue.run('reportConnectionTimeline', async () => void order.push('line'));
  const read = queue.run('getSnapshot', async () => void order.push('read'));
  await Promise.all([line, read]);
  assert.deepEqual(order, ['line', 'read']);
  release();
  await slow;
});
