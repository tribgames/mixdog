import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { beginEdit, BrowserGuestStateStore } from './host-state.ts';
import { watchGuestTeardown } from './guest-teardown.ts';
import { createBrowserPagePower, FRAME_REST_DELAY_MS, reclaimIdleUserSessions } from './page-power.ts';
import { BrowserSessionRegistry } from './session-registry.ts';
import { BACKGROUND_PAGE_IDLE_MS, IDLE_RELEASE_MS } from './tab-policy.ts';

function guest(id) {
  return Object.assign(new EventEmitter(), {
    id,
    log: [],
    destroyed: false,
    crashed: false,
    view: { rate: 60, painting: true },
    isDestroyed() {
      return this.destroyed;
    },
    isCrashed() {
      return this.crashed;
    },
    isOffscreen() {
      if (this.destroyed) throw new TypeError('Object has been destroyed');
      return true;
    },
    setBackgroundThrottling(allowed) {
      this.log.push(`throttle:${allowed}`);
    },
    startPainting() {
      this.view.painting = true;
      this.log.push('start');
    },
    stopPainting() {
      this.view.painting = false;
      this.log.push('stop');
    },
    isPainting() {
      return this.view.painting;
    },
    invalidate() {
      this.log.push('invalidate');
    },
    setFrameRate(rate) {
      this.view.rate = rate;
      this.log.push(`rate:${rate}`);
    },
    getFrameRate() {
      return this.view.rate;
    },
  });
}

test('a page is throttled and stops painting when no panel displays it, and restores on show', () => {
  const displayed = new Set();
  const power = createBrowserPagePower({ isDisplayed: (g) => displayed.has(g) });
  const page = guest(1);
  displayed.add(page);
  power.track(page);
  assert.deepEqual(page.log, ['throttle:false', 'start', 'invalidate']);
  displayed.delete(page);
  power.refresh(page);
  assert.deepEqual(page.log.slice(3), ['throttle:true', 'stop']);
  power.refresh(page);
  assert.equal(page.log.length, 5, 'refresh is idempotent');
  displayed.add(page);
  power.refresh(page);
  assert.deepEqual(page.log.slice(5), ['throttle:false', 'start', 'invalidate']);
});

test('an agent command unthrottles a hidden page for its duration only', () => {
  const power = createBrowserPagePower({ isDisplayed: () => false });
  const page = guest(1);
  power.track(page);
  assert.deepEqual(page.log, ['throttle:true', 'stop']);
  const first = power.drive(page);
  const second = power.drive(page);
  assert.equal(power.isActive(page), true);
  assert.deepEqual(page.log.slice(2), ['throttle:false', 'start', 'invalidate']);
  first();
  first();
  assert.equal(power.isActive(page), true, 'a second command still drives the page');
  second();
  assert.equal(power.isActive(page), false);
  assert.deepEqual(page.log.slice(5), ['throttle:true', 'stop']);
});

test('a closing page gets no native call and arms no rest', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const power = createBrowserPagePower({ isDisplayed: () => false });
  const page = guest(1);
  watchGuestTeardown(page);
  power.track(page);
  const release = power.drive(page);
  page.log.length = 0;
  page.emit('close');
  const armed = t.mock.method(globalThis, 'setTimeout');
  release();
  power.drive(page)();
  assert.equal(armed.mock.callCount(), 0);
  t.mock.timers.tick(FRAME_REST_DELAY_MS);
  assert.deepEqual(page.log, []);
});

function harness(options = {}) {
  const sessions = new BrowserSessionRegistry();
  const displayed = new Set();
  const power = createBrowserPagePower({ isDisplayed: (g) => displayed.has(g) });
  const origin = Date.now();
  const unloaded = [];
  const held = new Set();
  const downloading = new Set();
  const page = (sessionId, id) => {
    const g = guest(id);
    sessions.registerVisibleGuest(g);
    sessions.bindVisibleGuest(sessionId, id, true);
    power.track(g);
    return g;
  };
  const background = (sessionId, name, id, extra = {}) => {
    const g = guest(id);
    power.track(g);
    sessions.setBackgroundPage(sessionId, name, { window: {}, guest: g, lastUsedAt: origin, kind: 'agent', ...extra });
    return g;
  };
  const run = (now) =>
    reclaimIdleUserSessions({
      sessions,
      power,
      isBackgroundBusy: options.busy ?? (() => false),
      holdsPage: options.holdsPage ?? ((g) => held.has(g)),
      downloading: (sessionId) => downloading.has(sessionId),
      unload: (sessionId) => unloaded.push(sessionId),
      now,
    });
  return { sessions, power, displayed, origin, unloaded, held, downloading, page, background, run };
}

test('displayed, driven, busy and held sessions stay loaded; an idle one unloads', () => {
  const h = harness({ busy: (sessionId, name) => sessionId === 'busy' && name === 'work' });
  h.page('idle', 1);
  h.displayed.add(h.page('shown', 2));
  h.power.drive(h.page('driven', 3));
  h.page('busy', 5);
  h.background('busy', 'work', 7);
  h.held.add(h.page('typed', 8));
  h.page('download', 9);
  h.downloading.add('download');
  h.run(h.origin + IDLE_RELEASE_MS - 1_000);
  assert.deepEqual(h.unloaded, [], 'not idle long enough');
  h.run(h.origin + IDLE_RELEASE_MS + 60_000);
  assert.deepEqual(h.unloaded, ['idle']);
});

test("the agent's edits keep its session loaded while the turn waits, and stop once the turn ends", () => {
  const state = new BrowserGuestStateStore();
  const h = harness({ holdsPage: (g, sessionId) => state.holdsUnfinishedWork(g, h.sessions.turnLive(sessionId)) });
  beginEdit(state.for(h.page('filled', 1)), 'agentEdits')();
  h.page('idle', 2);
  h.sessions.beginTurn('filled', 1);
  h.sessions.beginTurn('idle', 1);
  // Both turns wait on the user well past the live-turn idle time.
  h.run(h.origin + BACKGROUND_PAGE_IDLE_MS + 60_000);
  assert.deepEqual(h.unloaded, ['idle']);
  const finishedAt = h.origin + BACKGROUND_PAGE_IDLE_MS + 2 * 60_000;
  h.sessions.finishTurn('filled', 1, finishedAt);
  h.run(finishedAt + IDLE_RELEASE_MS);
  assert.equal(h.unloaded.includes('filled'), true);
});

test('a hung renderer never holds a pass up: sessions are judged and unloaded within the call', () => {
  const h = harness();
  let asked = 0;
  const hung = h.page('hung', 1);
  hung.executeJavaScriptInIsolatedWorld = () => {
    asked += 1;
    return new Promise(() => {});
  };
  h.page('other', 2);
  assert.equal(h.run(h.origin + IDLE_RELEASE_MS + 60_000), undefined);
  assert.deepEqual(h.unloaded, ['hung', 'other']);
  assert.equal(asked, 0);
});
