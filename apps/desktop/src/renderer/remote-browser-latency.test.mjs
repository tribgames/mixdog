// The remote browser open over a slow link: the real call queue, input queue and input client against a PC 200 ms away each way.
import assert from 'node:assert/strict';
import test, { mock } from 'node:test';

import { createRemoteBrowserInputQueue } from './remote-browser-input.ts';
import { createRemoteBrowserInputClient } from './remote-browser-input-client.ts';
import { createPhoneTouchController } from './remote-browser-touch.ts';
import { runQueued } from './remote-protocol-queue.ts';

const FRAME_MS = 16;
const RENEW_MS = 2_000;
const LEASE_MS = 4_000;
const SESSION = 's1';

const settle = () => new Promise((resolve) => setImmediate(resolve));

/** `ordered`: the PC applies input in the order it arrives; an older one may swap two controls it holds at once. */
function world({ ordered, oneWayMs = 200 }) {
  let now = 0;
  const after = (ms, run) => setTimeout(run, ms);
  const ctx = {};
  const out = new Map();
  const outstanding = (method) => out.get(method) ?? 0;
  const pc = { applied: [], renewals: [], lapses: 0, swapped: [], refusedSignals: 0 };
  let lease = null;

  const onArrival = (method, params) => {
    if (method === 'browserRemoteControl') pc.applied.push({ at: now, input: params[1] });
    if (method === 'browserRemoteStream') {
      if (lease !== null) clearTimeout(lease);
      pc.renewals.push(now);
      lease = after(LEASE_MS, () => {
        lease = null;
        pc.lapses += 1;
      });
    }
    if (method === 'browserRemoteWebrtcSignal' && lease === null) pc.refusedSignals += 1;
  };
  const streams = [];
  const wire = (method, params, before) =>
    new Promise((resolve) => {
      // The PC runs calls it holds at once in any order; only what waits for an answer is sure of its place.
      if (method === 'browserRemoteControl' && !params[2] && outstanding(method)) pc.swapped.push(method);
      if (method === 'browserRemoteWebrtcSignal' && (outstanding(method) || before.some((stream) => !stream.answered)))
        pc.swapped.push(method);
      out.set(method, outstanding(method) + 1);
      after(oneWayMs, () => {
        onArrival(method, params);
        after(oneWayMs, () => {
          out.set(method, outstanding(method) - 1);
          resolve();
        });
      });
    });
  const call = async (method, params = []) => {
    const before = [...streams];
    const asked = { answered: false };
    if (method === 'browserRemoteStream') streams.push(asked);
    await runQueued(ctx, method, params, () => wire(method, params, before));
    asked.answered = true;
  };
  /** How long the page waits for a call beyond its own round trip. */
  const waits = async (method, params) => {
    const asked = now;
    await call(method, params);
    return now - asked - 2 * oneWayMs;
  };

  const failures = [];
  const queue = createRemoteBrowserInputQueue({
    send: (input, order) => call('browserRemoteControl', order ? [SESSION, input, order] : [SESSION, input]),
    pipelined: () => ordered,
    failure: (message) => failures.push(message),
    settled() {},
  });
  const client = createRemoteBrowserInputClient({
    frame: () => ({ documentId: 'p1:0', width: 100, height: 100, viewportWidth: 100, viewportHeight: 100 }),
    send: (input) => queue.enqueue(input),
    pipelined: () => ordered,
    failure: (message) => failures.push(message),
    shortcut() {},
    requestFrame: (callback) => after(FRAME_MS, callback),
    cancelFrame: clearTimeout,
  });
  return {
    pc,
    call,
    waits,
    client,
    failures,
    stream: () => void call('browserRemoteStream', [SESSION, { maxWidth: 800, maxHeight: 600 }]),
    /** `each(ms)` runs before every step of the clock. */
    async run(ms, each = () => {}) {
      for (const end = now + ms; now < end; ) {
        each(now);
        now += 4;
        mock.timers.tick(4);
        await settle();
      }
    },
  };
}

const pointer = (phase, x, y, buttons = 0) => ({
  type: 'pointer',
  phase,
  x,
  y,
  button: phase === 'mouseMoved' && !buttons ? 'none' : 'left',
  buttons,
  modifiers: 0,
  clickCount: 1,
});
const wheel = (x, y, deltaY) => ({ type: 'wheel', x, y, deltaX: 0, deltaY });

/** The live view as the pane keeps it: renewed every 2 s, its frames acknowledged, its WebRTC signals as they come. */
const view = (w, made = []) => {
  let n = 0;
  return (ms) => {
    if (ms % RENEW_MS === 0) w.stream();
    if (ms >= 400 && ms % 400 === 0) void w.call('browserRemoteStreamAck', [SESSION, ms]);
    if (ms >= 100 && ms <= 1_300 && ms % 100 === 0) void w.call('browserRemoteWebrtcSignal', [{ candidate: ms }]);
    // A page that finished loading, an address being typed, a tab opened.
    if (ms % 1_000 === 0) {
      void w.call('browserCredentialSuggestions', [SESSION]);
      void w.call('browserHistorySearch', ['doc']);
      void w.call('browserRemoteTabOpen', ['https://example.com']);
    }
    if (ms % 8 === 0) {
      n += 1;
      w.client.fire(pointer('mouseMoved', n % 97, 5));
    }
    // A click somewhere else every 700 ms, a key every 1.1 s.
    if (ms > 0 && ms % 700 === 0) {
      const at = 100 + ms / 100;
      for (const action of [
        pointer('mouseMoved', at, 1),
        pointer('mousePressed', at, 1, 1),
        pointer('mouseReleased', at, 1),
      ]) {
        w.client.fire(action);
        if (action.phase !== 'mouseMoved') made.push(`${action.phase}@${action.x}`);
      }
    }
    if (ms > 0 && ms % 1_100 === 0) {
      w.client.fire({ type: 'key', key: `F${ms}` });
      made.push(`F${ms}`);
    }
  };
};
const steps = (w) =>
  w.pc.applied
    .map(({ input }) => input)
    .filter((input) => input.type === 'key' || (input.type === 'pointer' && input.phase !== 'mouseMoved'))
    .map((input) => input.key ?? `${input.phase}@${input.x}`);

/** What a chat send, a session switch and two reads asked every 1.5 s wait beyond their round trip, at worst. */
async function waitsWhile(w, ms, each = () => {}) {
  const waited = {};
  const asked = [];
  const ask = (name, method, params) =>
    asked.push(w.waits(method, params).then((late) => (waited[name] = Math.max(waited[name] ?? 0, late))));
  await w.run(ms, (at) => {
    each(at);
    if (at > 0 && at % 1_500 === 0) {
      ask('send', 'submitToSession', [{ sessionId: 'c1' }]);
      ask('switch', 'prefetchSession', ['c2']);
      ask('snapshot', 'getSnapshot', []);
      ask('review', 'gitReview', []);
    }
  });
  await w.run(6_000, (at) => at % RENEW_MS === 0 && w.stream());
  return { waited, answered: Promise.all(asked) };
}

for (const ordered of [true, false]) {
  const host = ordered ? 'a PC that orders input' : 'an older PC';

  test(`400 ms and the pointer moving, ${host}: no other call waits for the browser`, async (t) => {
    mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
    t.after(() => mock.timers.reset());
    const closed = await waitsWhile(world({ ordered }), 9_000);
    await closed.answered;
    const w = world({ ordered });
    const open = await waitsWhile(w, 9_000, view(w));
    assert.deepEqual(open.waited, closed.waited);
  });

  test(`400 ms and the pointer moving, ${host}: the lease holds and every step arrives in its place`, async (t) => {
    mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
    t.after(() => mock.timers.reset());
    const w = world({ ordered });
    const made = [];
    await w.run(9_000, view(w, made));
    // An older PC takes a step per round trip.
    await w.run(ordered ? 1_000 : 20_000, (at) => at % RENEW_MS === 0 && w.stream());
    assert.equal(w.pc.lapses, 0, `the lease lapsed; renewals reached the PC at ${w.pc.renewals}`);
    assert.equal(w.pc.refusedSignals, 0);
    assert.deepEqual(w.pc.swapped, [], 'nothing whose order counts is out at once where the PC may swap it');
    assert.deepEqual(w.failures, []);
    assert.deepEqual(steps(w), made);
  });

  test(`400 ms, scrolling while the pointer moves, ${host}: each scroll lands where it was made, before what came after`, async (t) => {
    mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
    t.after(() => mock.timers.reset());
    const w = world({ ordered });
    // Three stretches: a list at x = 10, the page at x = 50 and a list at x = 90, a click ending each.
    const places = [10, 50, 90];
    await w.run(1_800, (ms) => {
      const x = places[Math.floor(ms / 600)];
      if (ms % 16 === 0) {
        w.client.fire(pointer('mouseMoved', x, (ms / 16) % 2));
        w.client.fire(wheel(x, 7, 3));
      }
      if (ms % 600 === 596) w.client.fire(pointer('mousePressed', x, 7, 1));
    });
    await w.run(ordered ? 1_000 : 9_000);
    let stretch = 0;
    const scrolled = [0, 0, 0];
    for (const { input } of w.pc.applied) {
      assert.equal(input.x, places[stretch], 'nothing of one place arrives among another’s');
      if (input.type === 'wheel') scrolled[stretch] += input.deltaY;
      if (input.phase === 'mousePressed') stretch += 1;
    }
    assert.equal(stretch, 3);
    // 38, 37 and 38 frames of 3 px.
    assert.deepEqual(scrolled, [114, 111, 114], 'and no scroll of one place is lost');
    assert.deepEqual(w.failures, []);
  });

  test(`400 ms, a finger scrolling, ${host}: the whole way is scrolled where the finger began, in time`, async (t) => {
    mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
    t.after(() => mock.timers.reset());
    const w = world({ ordered });
    const touch = createPhoneTouchController({
      page: (x, y) => ({ x, y }),
      pageDelta: (x, y) => ({ x, y }),
      send: (action) => w.client.fire(action),
      pan() {},
      panning: () => false,
      now: () => 0,
      requestFrame: () => 0,
      cancelFrame() {},
    });
    touch.down(1, 50, 900);
    await w.run(800, (ms) => ms % 8 === 0 && touch.move(1, 50, 900 - ms / 2));
    await w.run(1_000);
    const wheels = w.pc.applied.map(({ input }) => input);
    assert.ok(wheels.every((input) => input.type === 'wheel' && input.y === wheels[0].y));
    assert.equal(
      wheels.reduce((sum, input) => sum + input.deltaY, 0),
      396
    );
    touch.dispose();
  });

  test(`a fast link, ${host}: every frame's move goes out with its frame`, async (t) => {
    mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
    t.after(() => mock.timers.reset());
    const w = world({ ordered, oneWayMs: 4 });
    await w.run(1_600, (ms) => ms % 8 === 0 && w.client.fire(pointer('mouseMoved', ms, 5)));
    assert.ok(w.pc.applied.length >= 1_600 / (FRAME_MS + 8), `${w.pc.applied.length} moves reached the page`);
    for (const { at, input } of w.pc.applied) assert.ok(at - input.x <= FRAME_MS + 8, 'none is older than its frame');
  });
}

/** The connection's calls against a PC 200 ms away that runs input as it arrives; a tab is shown once its control arrives. */
function tabbedWorld() {
  const ctx = {};
  const arrived = [];
  const call = (method, params, name) =>
    runQueued(
      ctx,
      method,
      params,
      () =>
        new Promise((resolve) => {
          setTimeout(() => {
            arrived.push(name);
            setTimeout(resolve, 200);
          }, 200);
        })
    );
  let seq = 0;
  const run = async (ms) => {
    for (let at = 0; at < ms; at += 4) {
      mock.timers.tick(4);
      await settle();
    }
  };
  return {
    arrived,
    call,
    run,
    tab: (id) => void call('browserRemoteControl', [SESSION, { type: 'select-tab', tabId: id }], `tab ${id}`),
    ordered: (name) =>
      void call('browserRemoteControl', [SESSION, { type: name }, { v: 1, stream: 'q', run: 1, seq: ++seq }], name),
  };
}

test('400 ms: a page control and a login asked after a tab reach that tab, and a later tab does not pass them', async (t) => {
  mock.timers.enable({ apis: ['setTimeout'] });
  t.after(() => mock.timers.reset());
  const w = tabbedWorld();
  w.ordered('stop');
  w.tab(2);
  w.tab(3);
  w.ordered('reload');
  w.ordered('back');
  void w.call('browserCredentialFill', [SESSION, 'c'], 'fill');
  w.tab(4);
  await w.run(2_400);
  assert.deepEqual(w.arrived, ['stop', 'tab 2', 'tab 3', 'reload', 'back', 'fill', 'tab 4']);
});

test('400 ms: controls with no tab among them follow each other without waiting for an answer', async (t) => {
  mock.timers.enable({ apis: ['setTimeout'] });
  t.after(() => mock.timers.reset());
  const w = tabbedWorld();
  for (const name of ['back', 'forward', 'reload']) w.ordered(name);
  w.tab(2);
  await w.run(208);
  assert.deepEqual(w.arrived, ['back', 'forward', 'reload', 'tab 2']);
});

for (const release of ['browserRemoteTabClose', 'browserReleasePage']) {
  test(`400 ms: no renewal asked before it reaches a page that ${release} let go`, async (t) => {
    mock.timers.enable({ apis: ['setTimeout'] });
    t.after(() => mock.timers.reset());
    const w = tabbedWorld();
    for (const name of ['renewal', 'renewal']) void w.call('browserRemoteStream', ['main-browser-a', {}], name);
    void w.call(release, ['main-browser-a'], 'release');
    await w.run(1_600);
    assert.deepEqual(w.arrived, ['renewal', 'renewal', 'release']);
  });
}

test('what a page that is gone was still owed is dropped, and typing held for its field keeps its place', async (t) => {
  mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
  t.after(() => mock.timers.reset());
  const sent = [];
  const lost = [];
  let field = null;
  const answers = [];
  const client = createRemoteBrowserInputClient({
    frame: () => ({ documentId: 'p1:0', width: 1, height: 1, viewportWidth: 1, viewportHeight: 1 }),
    send: (input) => {
      sent.push(input);
      return new Promise((resolve) => answers.push(resolve));
    },
    failure: assert.fail,
    lost: (action) => lost.push(action.type),
    secretField: () => field,
    shortcut() {},
    requestFrame: (callback) => setTimeout(callback, FRAME_MS),
    cancelFrame: clearTimeout,
  });
  client.fire(pointer('mouseMoved', 1, 1));
  mock.timers.tick(FRAME_MS);
  // The first is out: these wait, and go with the page.
  client.fire(pointer('mouseMoved', 2, 2));
  client.fire(wheel(2, 2, 9));
  client.reset();
  answers[0]();
  await settle();
  mock.timers.tick(100);
  assert.equal(sent.length, 1);
  // The field is not known yet: the text waits, the scroll and the click made after it behind it.
  client.fire({ type: 'text', text: 'a' });
  client.fire(wheel(3, 3, 5));
  client.fire(pointer('mousePressed', 3, 3, 1));
  assert.equal(sent.length, 1);
  field = '7';
  client.settle('p1:0');
  assert.deepEqual(
    sent.slice(1).map((input) => [input.type, input.secretField]),
    [
      ['text', '7'],
      ['wheel', undefined],
      ['pointer', undefined],
    ]
  );
  assert.deepEqual(lost, []);
});