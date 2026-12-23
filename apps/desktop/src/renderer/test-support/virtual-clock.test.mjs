import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import { VIRTUAL_CLOCK } from './virtual-clock.mjs';

class Channel {
  port1 = { onmessage: null };
  port2 = { postMessage: () => setImmediate(() => this.port1.onmessage()) };
}

// A page that waits for real work under load lets days of virtual time pass, its interval timers alone in it.
test('time goes on by whole frames however long the page has lived', async () => {
  const window = {
    requestAnimationFrame: (callback) => setImmediate(callback),
    setTimeout: (callback, delay) => setTimeout(callback, delay).unref(),
  };
  const document = { hidden: false, getAnimations: () => [] };
  vm.runInNewContext(VIRTUAL_CLOCK, { window, document, performance: {}, MessageChannel: Channel });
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
