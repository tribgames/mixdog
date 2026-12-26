import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import { VIRTUAL_CLOCK } from './virtual-clock.mjs';

class Channel {
  port1 = { onmessage: null };
  port2 = { postMessage: () => setImmediate(() => this.port1.onmessage()) };
}

// A page of the clock alone. `waited` is the real ms its real timers were asked to wait, each over at once, so what a
// case counts is the same on any machine.
function clockPage(globals = {}) {
  const page = { waited: 0, animations: [] };
  const window = {
    requestAnimationFrame: (callback) => setImmediate(callback),
    setTimeout: (callback, delay) =>
      setImmediate(() => {
        page.waited += delay;
        callback();
      }),
    clearTimeout: clearImmediate,
  };
  const element = () => ({ style: {}, isConnected: true, attachShadow: () => ({ appendChild: (child) => child }) });
  const document = { hidden: false, getAnimations: () => page.animations, createElement: element };
  const performance = {};
  const context = vm.createContext({ window, document, performance, MessageChannel: Channel, ...globals });
  vm.runInContext(VIRTUAL_CLOCK, context);
  return Object.assign(page, { window, performance, context });
}

test('time goes on by whole frames however long the page has lived', async () => {
  const { window } = clockPage();
  for (const at of [2_000, 547_021_000, 553_081_000, 1_078_141_000, 2_181_301_000]) {
    const frames = await new Promise((resolve) => {
      const times = [at];
      const tick = (time) => {
        times.push(time);
        if (times.length > 40) resolve(times);
        else window.requestAnimationFrame(tick);
      };
      const now = window.lived ?? 1_000;
      window.setTimeout(() => {
        window.requestAnimationFrame(tick);
        window.setTimeout(() => resolve(times), 310);
      }, at - now);
    });
    window.lived = at + 310;
    assert.equal(frames.length, 19, `310 ms from ${at} are 18 frames (${frames.length - 1})`);
    for (const [index, time] of frames.slice(1).entries())
      assert.ok(Math.abs(time - frames[index] - 1000 / 60) < 1e-3, `frame ${index + 1} at ${time}`);
  }
  window.virtualClock.hold();
});

for (const [label, renew] of [
  ['an interval', (window, tick) => window.setInterval(tick, 1_000)],
  [
    'a timeout its own callback sets again',
    (window, tick) => {
      const again = () => {
        tick();
        window.setTimeout(again, 1_000);
      };
      window.setTimeout(again, 1_000);
    },
  ],
]) {
  test(`with only ${label} left the page's time is no faster than real time, and it ticks on`, async () => {
    const page = clockPage();
    // The first ticks of a chain are timeouts like any other.
    const ticks = await new Promise((resolve) => {
      const seen = [];
      renew(page.window, () => {
        seen.push({ at: page.performance.now(), waited: page.waited });
        if (seen.length === 30) resolve(seen);
      });
    });
    page.window.virtualClock.hold();
    const [from, to] = [ticks[9], ticks[29]];
    assert.equal(to.at - from.at, 20_000);
    assert.ok(to.waited - from.waited >= 19_999, `20 s of its time in ${to.waited - from.waited} ms`);
  });
}

test('a timer minutes ahead is reached without waiting, the intervals before it ticking', async () => {
  const page = clockPage();
  let ticks = 0;
  page.window.setInterval(() => (ticks += 1), 1_000);
  const waited = page.waited;
  await new Promise((resolve) => page.window.setTimeout(resolve, 600_500));
  page.window.virtualClock.hold();
  assert.equal(ticks, 600);
  assert.equal(page.waited, waited);
});

test('an animation that starts while only an interval is left runs at once, not from the next tick', async () => {
  const page = clockPage();
  page.window.setInterval(() => {}, 60_000);
  await new Promise((resolve) => setImmediate(resolve));
  const finished = new Promise((resolve) => {
    const animation = {
      playState: 'running',
      playbackRate: 1,
      currentTime: 0,
      effect: { getComputedTiming: () => ({ endTime: 200 }) },
      finish() {
        this.playState = 'finished';
        resolve(page.performance.now());
      },
    };
    page.animations.push(animation);
  });
  const at = await finished;
  page.window.virtualClock.hold();
  assert.ok(at < 1_300, `finished at ${at}`);
});

test("React's render marks, each a message to the test, are off", async () => {
  let messages = 0;
  const page = clockPage({ console: { timeStamp: () => (messages += 1) } });
  // As react-dom's dev build looks for it, once, when it loads.
  const marks = vm.runInContext(`typeof console.timeStamp === 'function'`, page.context);
  await new Promise((resolve) => {
    let renders = 0;
    page.window.setInterval(() => {
      renders += 1;
      if (marks) vm.runInContext('console.timeStamp()', page.context);
      if (renders === 100) resolve();
    }, 1_000);
  });
  page.window.virtualClock.hold();
  assert.equal(messages, 0);
});
