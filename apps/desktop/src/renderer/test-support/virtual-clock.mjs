// Launch the browser with these args: each virtual frame runs in a real one, as soon as the one before is drawn. No case
// under the clock looks at pixels, which a GPU process costs a fifth more CPU to draw, and far more on a machine with none.
// The browser's own window would draw its tabs' motions at that pace too.
export const VIRTUAL_CLOCK_ARGS = ['--disable-frame-rate-limit', '--disable-gpu', '--animation-duration-scale=0'];

/** Install before the bundle under test. The document timeline is stopped first, for as long as the page lives: an
 *  animation stands at its start however long the machine takes, until the clock moves it. */
export async function installVirtualClock(page) {
  const cdp = await page.createCDPSession();
  await cdp.send('Animation.setPlaybackRate', { playbackRate: 0 });
  await page.evaluate(VIRTUAL_CLOCK);
}

/** The clock alone, without the stopped timeline: animations go on in real time too. */
export const VIRTUAL_CLOCK = `
  (() => {
    const real = {
      raf: window.requestAnimationFrame.bind(window),
      setTimeout: window.setTimeout.bind(window),
      clearTimeout: window.clearTimeout.bind(window),
    };
    // React's dev build marks every render with it, and each mark sends the page's metrics to the test (puppeteer enables
    // the Performance domain): thousands a second, which a busy machine takes in later than the test's own calls time out.
    delete console.timeStamp;
    const FRAME_MS = 1000 / 60;
    const EPOCH = Date.now();
    let now = 1000;
    let order = 0;
    let ids = 0;
    const timers = new Map();
    let frameCallbacks = new Map();
    let runningCallbacks = new Map();
    let wake = null;
    const poke = () => {
      if (wake) {
        const resume = wake;
        wake = null;
        resume();
      }
    };

    Object.defineProperty(performance, 'now', { configurable: true, writable: true, value: () => now });
    Date.now = () => EPOCH + Math.floor(now);
    // A timer set by a timer, more than five deep, waits 4 ms at least, as in a browser: a chain of none never let time pass.
    let nesting = 0;
    window.setTimeout = (callback, delay = 0, ...args) => {
      const id = ++ids;
      const depth = nesting + 1;
      const wait = Math.max(depth > 5 ? 4 : 0, Number(delay) || 0);
      timers.set(id, { at: now + wait, order: ++order, callback, args, every: null, depth });
      poke();
      return id;
    };
    window.setInterval = (callback, delay = 0, ...args) => {
      const id = ++ids;
      const every = Math.max(1, Number(delay) || 0);
      timers.set(id, { at: now + every, order: ++order, callback, args, every });
      poke();
      return id;
    };
    window.clearTimeout = window.clearInterval = (id) => void timers.delete(id);
    window.requestAnimationFrame = (callback) => {
      const id = ++ids;
      frameCallbacks.set(id, callback);
      poke();
      return id;
    };
    window.cancelAnimationFrame = (id) => {
      frameCallbacks.delete(id);
      runningCallbacks.delete(id);
    };

    // The virtual time each running animation started at. One the page holds (paused, or at rate 0) stands still, and
    // starts from where it stands once let go; a finished one stays so.
    const started = new WeakMap();
    const runningAnimations = () =>
      document.getAnimations().filter((animation) => {
        const runs = animation.playState === 'running' && animation.playbackRate !== 0;
        if (!runs) started.delete(animation);
        else if (!started.has(animation)) started.set(animation, now - (Number(animation.currentTime) || 0));
        return runs;
      });
    // A script that gives one its start gives it the time of the last frame, where all that run stand between two frames.
    let steppedAt = now;
    const start = Object.getOwnPropertyDescriptor(Animation.prototype, 'startTime');
    Object.defineProperty(Animation.prototype, 'startTime', {
      ...start,
      set(value) {
        start.set.call(this, value);
        if (value !== null && !started.has(this)) started.set(this, steppedAt - (Number(this.currentTime) || 0));
      },
    });
    // One that reaches its end is finished, so its end events fire.
    const stepAnimations = () => {
      steppedAt = now;
      for (const animation of runningAnimations()) {
        const end = animation.effect?.getComputedTiming().endTime;
        const elapsed = now - started.get(animation);
        if (Number.isFinite(end) && elapsed >= end) animation.finish();
        else animation.currentTime = elapsed;
      }
    };

    let held = false;
    let acts = 0;
    window.virtualClock = {
      hold() {
        held = true;
      },
      release() {
        held = false;
        poke();
      },
      // Time passes while act runs, and is held again after the last one.
      async during(act) {
        acts += 1;
        this.release();
        try {
          return await act();
        } finally {
          acts -= 1;
          if (acts === 0) this.hold();
        }
      },
    };

    // Frames go on while an animation still runs, so it moves by the virtual time that passes, not when a script next asks.
    const animating = () =>
      document.getAnimations().some((animation) => Number.isFinite(animation.effect?.getComputedTiming().endTime) && animation.playState !== 'finished');
    // A harness asks it whether a fade or other motion still runs.
    window.virtualClockAnimating = animating;

    const channelTask = () =>
      new Promise((resolve) => {
        const channel = new MessageChannel();
        channel.port1.onmessage = () => resolve();
        channel.port2.postMessage(0);
      });
    const settle = async () => {
      for (let turn = 0; turn < 3; turn += 1) {
        await Promise.resolve();
        await channelTask();
      }
    };
    const dueTimer = () => {
      let best = null;
      for (const [id, timer] of timers) {
        if (!best || timer.at < best.timer.at || (timer.at === best.timer.at && timer.order < best.timer.order)) best = { id, timer };
      }
      return best;
    };
    // An interval, or a timeout set by a timer time after time: it is always there, so it is nothing the page waits for.
    const renewsItself = (timer) => timer.every !== null || timer.depth > 5;
    // While no other timer is left, the page waits for real work (a call of the test, a message), and its time passes no
    // faster than real time: the real ms the clock has stood at idleFrom count toward the next one. It looks up every
    // frame's time, since an animation may start without asking for a frame.
    let idleFrom = 0;
    let idled = 0;
    const idle = async (at) => {
      if (idleFrom !== now) {
        idleFrom = now;
        idled = 0;
      }
      const rest = Math.min(FRAME_MS, at - now - idled);
      if (rest <= 0) return false;
      waits = 'real work, with only timers that renew themselves left';
      keepDrawing(false);
      await new Promise((resolve) => {
        const beat = real.setTimeout(() => {
          idled += rest;
          wake = null;
          resolve();
        }, rest);
        wake = () => {
          real.clearTimeout(beat);
          resolve();
        };
      });
      return true;
    };
    // A frame within a microsecond of now is the one now. Virtual days pass in seconds up to a timer that far ahead, and
    // by then a frame count's rounding is wider than any smaller margin: the clock would stand still.
    const nextFrameAt = () => (Math.floor((now + 1e-3) / FRAME_MS) + 1) * FRAME_MS;
    const report = (error) =>
      real.setTimeout(() => {
        throw error;
      });
    // What the clock is at, for a call the page leaves unanswered (scripts/lib/test-browser-pool.mjs).
    let turns = 0;
    let waits = '';
    let realFrames = 0;
    let missedFrames = 0;
    window.waitingFor = () => {
      const timer = dueTimer();
      return 'the virtual clock at ' + now + ' ms, turn ' + turns + ', waits for ' + waits + '; ' + frameCallbacks.size +
        ' frame callbacks, ' + timers.size + ' timers' + (timer ? ' (the next at ' + timer.timer.at + ' ms)' : '') + '; ' +
        missedFrames + ' of ' + realFrames + ' real frames did not come in 250 ms';
    };
    // Chrome leaves out the wait for the screen only after a frame that drew something new: each draws one pixel anew. It
    // stands in a shadow tree of its own, where no observer of the page hears of it.
    const beat = document.createElement('frame-beat');
    beat.style.cssText = 'position:fixed;right:0;bottom:0;width:1px;height:1px;pointer-events:none;contain:strict';
    const pixel = beat.attachShadow({ mode: 'closed' }).appendChild(document.createElement('i'));
    let beats = 0;
    const repaint = () => {
      if (!beat.isConnected) document.documentElement.append(beat);
      beats += 1;
      pixel.style.cssText = 'display:block;height:1px;background:rgb(0 0 0 / ' + (1 + (beats % 3)) + '%)';
    };
    // An animation that runs, a stopped one too, asks the browser for frame after frame, and one of those that draws
    // nothing holds the next back for the screen: each draws, until the clock's own frame or while it stands.
    let drawing = false;
    let asked = false;
    const draw = () => {
      asked = false;
      repaint();
      keepDrawing(drawing);
    };
    const keepDrawing = (on) => {
      drawing = on;
      if (!on || asked) return;
      asked = true;
      real.raf(draw);
    };
    // Runs act among a real frame's callbacks, then lets that frame lay out and deliver its observers.
    // A page that is not on screen gets no frames: the timeout keeps the clock going (its observers then do not fire).
    // One that is on screen gets its frame, however late.
    const realFrame = (act) =>
      new Promise((resolve) => {
        waits = 'a real frame';
        realFrames += 1;
        let ran = false;
        const run = () => {
          if (ran) return;
          ran = true;
          keepDrawing(false);
          repaint();
          act().catch(report);
          void channelTask().then(resolve);
        };
        real.raf(run);
        const unlessShown = () => {
          if (ran) return;
          if (!document.hidden) return void real.setTimeout(unlessShown, 250);
          missedFrames += 1;
          run();
        };
        real.setTimeout(unlessShown, 250);
      });
    // Only microtasks are awaited, so all of it runs within the real frame's callback.
    const stepFrame = async (frameAt) => {
      // A timer set while the real frame was awaited may be due first.
      const timer = dueTimer();
      if (timer && timer.timer.at <= frameAt) return;
      now = frameAt;
      stepAnimations();
      runningCallbacks = frameCallbacks;
      frameCallbacks = new Map();
      for (const callback of runningCallbacks.values()) {
        try {
          callback(now);
        } catch (error) {
          report(error);
        }
        // What awaits this callback goes on before the next one runs, as in a browser.
        for (let turn = 0; turn < 10; turn += 1) await null;
      }
    };

    (async () => {
      // The scroll and animation events a frame leaves are dispatched in the real frame after it.
      let eventsOwed = false;
      for (;;) {
        turns += 1;
        waits = 'the tasks under way';
        await settle();
        if (held) {
          waits = 'its release';
          keepDrawing(false);
          await new Promise((resolve) => (wake = resolve));
          continue;
        }
        const timer = dueTimer();
        const frameAt = frameCallbacks.size || animating() ? nextFrameAt() : Infinity;
        if (frameAt !== Infinity && !(timer && timer.timer.at <= frameAt)) {
          await realFrame(() => stepFrame(frameAt));
          // What the frame's layout started, it started at the frame's time.
          if (now === frameAt) keepDrawing(runningAnimations().length > 0);
          eventsOwed = true;
          continue;
        }
        if (eventsOwed) {
          eventsOwed = false;
          await realFrame(async () => {});
          continue;
        }
        if (!timer) {
          waits = 'a timer or a frame to be asked for';
          keepDrawing(false);
          await new Promise((resolve) => (wake = resolve));
          continue;
        }
        if ([...timers.values()].every(renewsItself) && (await idle(timer.timer.at))) continue;
        now = Math.max(now, timer.timer.at);
        const { callback, args, every } = timer.timer;
        if (every === null) timers.delete(timer.id);
        else {
          timer.timer.at = now + every;
          timer.timer.order = ++order;
        }
        nesting = timer.timer.depth ?? 0;
        try {
          callback(...args);
        } catch (error) {
          report(error);
        }
        nesting = 0;
      }
    })();
  })();
`;

/** The reader's wheel turned over the transcript, through the browser's own input: its scroll takes real frames, so the
 *  virtual clock stands still until the scroll has ended, and after it until released. */
export async function wheelAndHoldClock(page, deltaY) {
  await page.evaluate(() => {
    window.virtualClock.hold();
    window.wheelScrolled = new Promise((resolve) =>
      document.addEventListener('scrollend', resolve, { capture: true, once: true })
    );
  });
  await page.mouse.wheel({ deltaY });
  await page.evaluate(() => window.wheelScrolled.then(() => undefined));
}

/** The same wheel, the clock going on once its scroll has ended. */
export async function wheelUnderVirtualClock(page, deltaY) {
  await wheelAndHoldClock(page, deltaY);
  await page.evaluate(() => window.virtualClock.release());
}
