import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { beginEdit, BrowserGuestStateStore } from './host-state.ts';
import { markGuestDetaching, watchGuestTeardown } from './guest-teardown.ts';
import { createBrowserLocalPrompts } from './local-prompts.ts';
import { createBrowserPagePower, FRAME_REST_DELAY_MS, reclaimIdleUserSessions } from './page-power.ts';
import { createRefUpload } from './ref-upload.ts';
import { browserRenderCheckpoint } from './render-checkpoint.ts';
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

test('a page handed to the user keeps running unthrottled with no panel showing it, and paints nothing', () => {
  const power = createBrowserPagePower({ isDisplayed: () => false });
  const page = guest(1);
  power.track(page);
  const release = power.hold(page);
  assert.deepEqual(page.log, ['throttle:true', 'stop', 'throttle:false']);
  assert.equal(power.isActive(page), true);
  assert.equal(power.isDriven(page), false, 'no agent command drives it');
  // An agent command, or the panel, coming and going does not end it.
  power.drive(page)();
  assert.equal(power.isActive(page), true);
  release();
  assert.equal(power.isActive(page), false);
  assert.equal(page.log.includes('throttle:true', 3), true);
});

test('an unused page rests its frame clock and gets the full rate back before it paints again', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const displayed = new Set();
  const power = createBrowserPagePower({ isDisplayed: (g) => displayed.has(g) });
  const page = guest(1);
  power.track(page);
  t.mock.timers.tick(FRAME_REST_DELAY_MS - 1);
  power.drive(page)();
  t.mock.timers.tick(FRAME_REST_DELAY_MS - 1);
  assert.equal(page.view.rate, 60, 'the pause between two commands keeps the full rate');
  t.mock.timers.tick(1);
  assert.ok(page.view.rate <= 15, `an unused page still runs at ${page.view.rate} frames a second`);

  const show = () => {
    displayed.add(page);
    power.refresh(page);
    return () => {
      displayed.delete(page);
      power.refresh(page);
    };
  };
  for (const use of [() => power.drive(page), show]) {
    page.log.length = 0;
    const release = use();
    assert.deepEqual(page.log, ['throttle:false', 'rate:60', 'start', 'invalidate']);
    t.mock.timers.tick(FRAME_REST_DELAY_MS * 2);
    assert.equal(page.view.rate, 60, 'a page in use never rests');
    release();
    t.mock.timers.tick(FRAME_REST_DELAY_MS);
    assert.ok(page.view.rate <= 15);
  }

  const release = power.hold(page);
  t.mock.timers.tick(FRAME_REST_DELAY_MS * 2);
  assert.deepEqual(page.view, { rate: 60, painting: false }, 'a held page runs at the full rate, unpainted');
  release();
  page.destroyed = true;
  page.log.length = 0;
  t.mock.timers.tick(FRAME_REST_DELAY_MS);
  assert.deepEqual(page.log, [], 'a destroyed page is left alone');
});

test('a page woken from its rest draws the two frames of a render checkpoint within its limit', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const power = createBrowserPagePower({ isDisplayed: () => false });
  const page = guest(1);
  power.track(page);
  t.mock.timers.tick(FRAME_REST_DELAY_MS);
  const restingInterval = 1000 / page.view.rate;
  power.drive(page);
  const fullInterval = 1000 / page.view.rate;
  const limits = [];
  new Function('document', 'setTimeout', 'requestAnimationFrame', `return ${browserRenderCheckpoint()}`)(
    { hidden: false },
    (_finish, ms) => limits.push(ms),
    () => 1
  );
  assert.equal(limits.length, 1);
  assert.ok(
    restingInterval + fullInterval < limits[0],
    `${restingInterval} + ${fullInterval} ms does not fit the checkpoint's ${limits[0]} ms`
  );
});

test('a navigation that commits a view made before the page was used or released takes the current state', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const power = createBrowserPagePower({ isDisplayed: () => false });
  const page = guest(1);
  power.track(page);
  t.mock.timers.tick(FRAME_REST_DELAY_MS);
  const restingView = { ...page.view };
  const release = power.drive(page);
  const drivenView = { ...page.view };
  page.view = restingView;
  page.emit('did-navigate');
  assert.deepEqual(page.view, { rate: 60, painting: true });
  release();
  t.mock.timers.tick(FRAME_REST_DELAY_MS);
  page.view = drivenView;
  page.emit('did-navigate');
  assert.equal(page.view.painting, false);
  assert.ok(page.view.rate <= 15);
  page.log.length = 0;
  page.emit('did-navigate');
  assert.deepEqual(page.log, [], 'a view already in line is left alone');
});

test('a destroyed page is let go: its rest timer and listeners end with it', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const cleared = t.mock.method(globalThis, 'clearTimeout');
  const power = createBrowserPagePower({ isDisplayed: () => false });
  const page = guest(1);
  power.track(page);
  cleared.mock.resetCalls();
  page.destroyed = true;
  page.emit('destroyed');
  assert.equal(cleared.mock.calls.filter((call) => call.arguments[0]).length, 1, 'the rest timer is cleared');
  assert.deepEqual(page.eventNames(), []);

  const gone = guest(2);
  gone.destroyed = true;
  power.track(gone);
  assert.deepEqual([gone.log, gone.eventNames()], [[], []], 'a page destroyed before it was tracked');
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

test('a page that survives its debugger detaching takes the change next turn', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const power = createBrowserPagePower({ isDisplayed: () => false });
  const page = guest(1);
  power.track(page);
  page.log.length = 0;
  markGuestDetaching(page);
  t.mock.timers.tick(FRAME_REST_DELAY_MS);
  assert.deepEqual(page.log, [], 'a rest that falls due waits the turn out');
  await new Promise(setImmediate);
  assert.deepEqual(page.log, ['rate:15']);
  page.log.length = 0;
  markGuestDetaching(page);
  const release = power.drive(page);
  assert.deepEqual(page.log, []);
  await new Promise(setImmediate);
  assert.deepEqual(page.log, ['throttle:false', 'rate:60', 'start', 'invalidate']);
  release();
});

test('a crashed page is left alone until its reload, which takes the current state', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const power = createBrowserPagePower({ isDisplayed: () => false });
  const page = guest(1);
  power.track(page);
  t.mock.timers.tick(FRAME_REST_DELAY_MS);
  page.log.length = 0;
  page.crashed = true;
  page.emit('render-process-gone', {}, { reason: 'crashed' });
  const release = power.drive(page);
  assert.deepEqual(page.log, []);
  page.crashed = false;
  page.emit('did-navigate');
  assert.deepEqual(page.log, ['throttle:false', 'rate:60', 'start', 'invalidate']);
  page.crashed = true;
  const releasedAt = Date.now();
  release();
  assert.ok(power.lastActiveAt(page) >= releasedAt, 'the end of its last use still counts');
  t.mock.timers.tick(FRAME_REST_DELAY_MS);
  assert.equal(page.log.length, 4);
  page.crashed = false;
  page.emit('did-navigate');
  assert.deepEqual(page.log.slice(4), ['throttle:true', 'stop']);
  t.mock.timers.tick(FRAME_REST_DELAY_MS);
  assert.deepEqual(page.log.slice(6), ['rate:15']);
});

test('an error page that commits a view made before a rest or a wake takes the current state', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const power = createBrowserPagePower({ isDisplayed: () => false });
  const page = guest(1);
  power.track(page);
  t.mock.timers.tick(FRAME_REST_DELAY_MS);
  const release = power.drive(page);
  page.view = { rate: 15, painting: false };
  page.emit('did-fail-load', {}, -105, 'NAME_NOT_RESOLVED', 'https://example.test/', true);
  assert.deepEqual(page.view, { rate: 60, painting: true });
  release();
  t.mock.timers.tick(FRAME_REST_DELAY_MS);
  page.view = { rate: 60, painting: true };
  page.emit('did-fail-load', {}, -105, 'NAME_NOT_RESOLVED', 'https://example.test/', true);
  assert.deepEqual(page.view, { rate: 15, painting: false });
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

test('every page of a live turn waits 10 minutes; once the turn ended all wait 5', () => {
  const h = harness();
  h.page('live', 1);
  h.background('live', 'tab', 2, { kind: 'user' });
  h.page('over', 3);
  h.background('over', 'tab', 4, { kind: 'popup' });
  h.sessions.beginTurn('live', 1);
  h.sessions.beginTurn('over', 1);
  h.sessions.finishTurn('over', 1, h.origin - 60_000);
  h.run(h.origin + IDLE_RELEASE_MS + 1_000);
  assert.deepEqual(h.unloaded, ['over']);
  h.run(h.origin + BACKGROUND_PAGE_IDLE_MS - 1_000);
  assert.equal(h.unloaded.includes('live'), false, 'a live turn keeps its pages');
  h.run(h.origin + BACKGROUND_PAGE_IDLE_MS + 1_000);
  assert.equal(h.unloaded.includes('live'), true);
});

test('a turn that only just ended is counted from its end', () => {
  const h = harness();
  h.page('s', 1);
  h.sessions.beginTurn('s', 1);
  const finishedAt = h.origin + 10 * 60_000;
  h.sessions.finishTurn('s', 1, finishedAt);
  h.run(finishedAt + 60_000);
  assert.deepEqual(h.unloaded, []);
  h.run(finishedAt + IDLE_RELEASE_MS + 1_000);
  assert.deepEqual(h.unloaded, ['s']);
});

test('a kept page unloads with its session like any other', () => {
  const h = harness();
  h.background('s', 'kept', 1, { keepAlive: true });
  h.run(h.origin + IDLE_RELEASE_MS + 1_000);
  assert.deepEqual(h.unloaded, ['s']);
});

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

test('a popup with a live opener holds its session loaded until the opener is gone', () => {
  const h = harness();
  const opener = h.page('s', 1);
  const popup = guest(2);
  h.power.track(popup);
  h.sessions.setBackgroundPage('s', 'popup-1', {
    window: {},
    guest: popup,
    lastUsedAt: h.origin,
    kind: 'popup',
    opener,
  });
  h.run(h.origin + IDLE_RELEASE_MS + 60_000);
  assert.deepEqual(h.unloaded, []);
  opener.isDestroyed = () => true;
  h.run(h.origin + IDLE_RELEASE_MS + 60_000);
  assert.deepEqual(h.unloaded, ['s']);
});

test("a person's edit holds its session, a failed upload does not; a press alone is no work", async () => {
  const state = new BrowserGuestStateStore();
  const h = harness({ holdsPage: (g, sessionId) => state.holdsUnfinishedWork(g, h.sessions.turnLive(sessionId)) });
  const uploads = createRefUpload({
    pendingFileChooser: (g) => state.for(g).pendingFileChooser,
    clearFileChooser: (g) => (state.for(g).pendingFileChooser = null),
    cdp: { call: async (_g, _method, _params, _signal, options = {}) => options.beforeDispatch?.() },
  });
  const prompts = createBrowserLocalPrompts({
    state,
    controller: () => 'any',
    dialogs: {},
    uploads,
    chooseFiles: async () => ({ canceled: false, filePaths: [fileURLToPath(import.meta.url)] }),
  });
  const choose = (page, chooser) => {
    state.for(page).pendingFileChooser = { mode: 'selectSingle', openedAt: 0, ...chooser };
    return prompts.answer(page, { type: 'choose-files', requestId: prompts.describe(page).fileChooser.id }, () => {});
  };
  beginEdit(state.for(h.page('typed', 1)), 'userEdits')();
  await choose(h.page('attached', 2), { backendNodeId: 7 });
  await assert.rejects(choose(h.page('failed', 3), {}), /no target element/);
  state.for(h.page('pressed', 4)).userInput = true;
  h.run(h.origin + IDLE_RELEASE_MS + 60_000);
  assert.deepEqual(h.unloaded, ['failed', 'pressed']);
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

test('a hand-over that outlasts the idle limits keeps its page loaded, its turn waiting or over', (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  const state = new BrowserGuestStateStore();
  const h = harness({ holdsPage: (g, sessionId) => state.holdsUnfinishedWork(g, h.sessions.turnLive(sessionId)) });
  // No panel displays any of them.
  const release = h.power.hold(h.page('waiting', 1));
  h.power.hold(h.page('ended', 2));
  h.page('idle', 3);
  for (const sessionId of ['waiting', 'ended', 'idle']) h.sessions.beginTurn(sessionId, 1);
  h.sessions.finishTurn('ended', 1, Date.now());
  const minutes = 15;
  for (let minute = 0; minute < minutes; minute += 1) {
    t.mock.timers.tick(60_000);
    h.run(Date.now());
  }
  assert.ok(minutes * 60_000 > BACKGROUND_PAGE_IDLE_MS && minutes * 60_000 > IDLE_RELEASE_MS);
  assert.deepEqual([...new Set(h.unloaded)], ['idle']);
  // Idle time counts from the end of the hand-over.
  release();
  t.mock.timers.tick(BACKGROUND_PAGE_IDLE_MS - 1_000);
  h.run(Date.now());
  assert.equal(h.unloaded.includes('waiting'), false);
  t.mock.timers.tick(2_000);
  h.run(Date.now());
  assert.equal(h.unloaded.includes('waiting'), true);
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

test('a page opened in an idle session keeps the session loaded', (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  const h = harness();
  h.page('quiet', 1);
  h.page('opening', 2);
  t.mock.timers.tick(IDLE_RELEASE_MS + 60_000);
  // Opened just before the pass, through the tracking every new page gets.
  h.background('opening', 'new', 3);
  h.run(Date.now());
  assert.deepEqual(h.unloaded, ['quiet']);
});

test('driven is reported apart from display', () => {
  const power = createBrowserPagePower({ isDisplayed: () => true });
  const page = guest(1);
  power.track(page);
  assert.equal(power.isDriven(page), false);
  const release = power.drive(page);
  assert.equal(power.isDriven(page), true);
  release();
  assert.equal(power.isDriven(page), false);
});
