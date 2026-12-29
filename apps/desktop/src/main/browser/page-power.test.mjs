import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { beginEdit, BrowserGuestStateStore } from './host-state.ts';
import { watchGuestTeardown } from './guest-teardown.ts';
import {
  createBrowserPagePower,
  FRAME_REST_DELAY_MS,
  PAGE_REST_DELAY_MS,
  reclaimIdleUserSessions,
} from './page-power.ts';
import { installBrowserPageRest } from './page-rest.ts';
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
    loading: false,
    url: 'https://page.test/',
    getURL() {
      return this.url;
    },
    isLoading() {
      return this.loading;
    },
    muted: false,
    isAudioMuted() {
      return this.muted;
    },
    setAudioMuted(muted) {
      this.muted = muted;
    },
    audible: false,
    isCurrentlyAudible() {
      return this.audible;
    },
    /** Its media starts or stops, as Electron tells it. */
    play(on) {
      this.emit(on ? 'media-started-playing' : 'media-paused');
      this.audible = on;
      this.emit('audio-state-changed');
    },
  });
}

test('a page nobody uses stops painting at once and becomes a hidden tab a moment later; shown, it runs at once', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const displayed = new Set();
  const power = createBrowserPagePower({
    isDisplayed: (g) => displayed.has(g),
    setActivity: (g, activity) => g.log.push(activity),
  });
  const page = guest(1);
  displayed.add(page);
  power.track(page);
  assert.deepEqual(page.log, ['throttle:false', 'drawn', 'start', 'invalidate']);
  displayed.delete(page);
  power.refresh(page);
  power.refresh(page);
  assert.deepEqual(page.log.splice(0).slice(4), ['stop']);
  t.mock.timers.tick(PAGE_REST_DELAY_MS);
  assert.deepEqual(page.log.splice(0), ['throttle:true', 'hidden']);
  displayed.add(page);
  power.refresh(page);
  assert.deepEqual(page.log, ['throttle:false', 'drawn', 'start', 'invalidate']);
});

test('a hidden page runs for the length of its commands and of the load they left, and rests between them', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const activity = [];
  const power = createBrowserPagePower({ isDisplayed: () => false, setActivity: (_g, next) => activity.push(next) });
  const page = guest(1);
  power.track(page);
  const first = power.drive(page);
  const second = power.drive(page);
  first();
  first();
  assert.equal(power.isActive(page), true, 'a second command still drives the page');
  second();
  assert.equal(power.isActive(page), false);
  t.mock.timers.tick(PAGE_REST_DELAY_MS - 1);
  const third = power.drive(page);
  t.mock.timers.tick(PAGE_REST_DELAY_MS);
  assert.deepEqual(activity.splice(0), ['drawn'], 'commands close together never let it rest');
  page.loading = true;
  third();
  t.mock.timers.tick(PAGE_REST_DELAY_MS * 5);
  assert.deepEqual(activity, []);
  page.loading = false;
  page.emit('did-stop-loading');
  t.mock.timers.tick(PAGE_REST_DELAY_MS);
  assert.deepEqual(activity.splice(0), ['hidden']);
  const release = power.hold(page);
  assert.deepEqual(activity.splice(0), ['still'], 'one handed to the user runs, undrawn');
  release();
  t.mock.timers.tick(PAGE_REST_DELAY_MS);
  assert.deepEqual(activity, ['hidden']);
});

test('a page in a call runs from its first live frame on until the last one ends or goes, however long it says nothing', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const activity = [];
  const power = createBrowserPagePower({ isDisplayed: () => false, setActivity: (_g, next) => activity.push(next) });
  const page = Object.assign(guest(1), { session: {} });
  power.track(page);
  t.mock.timers.tick(PAGE_REST_DELAY_MS);
  activity.length = 0;
  const ipc = new EventEmitter();
  installBrowserPageRest(ipc, page.session, power.live);
  const begins = (sender) => {
    const port = Object.assign(new EventEmitter(), { start() {} });
    ipc.emit('mixdog-browser-page-live', { sender, ports: [port] });
    return port;
  };
  begins({ session: {} });
  const frames = [begins(page), begins(page)];
  t.mock.timers.tick(600_000);
  frames[0].emit('close');
  t.mock.timers.tick(600_000);
  assert.deepEqual(activity.splice(0), ['drawn']);
  frames[1].emit('close');
  t.mock.timers.tick(PAGE_REST_DELAY_MS);
  assert.deepEqual(activity, ['hidden']);
});

test('a popup of an agent runs until what is sent into it has loaded, not until it is blank', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const activity = [];
  const power = createBrowserPagePower({ isDisplayed: () => false, setActivity: (_g, next) => activity.push(next) });
  const page = guest(1);
  page.url = 'about:blank';
  power.openedByAgent(page);
  power.track(page);
  page.emit('did-stop-loading');
  page.loading = true;
  page.emit('did-start-loading');
  t.mock.timers.tick(PAGE_REST_DELAY_MS * 5);
  assert.equal(activity.at(-1), 'drawn');
  page.url = 'https://idp.test/';
  page.loading = false;
  page.emit('did-stop-loading');
  t.mock.timers.tick(PAGE_REST_DELAY_MS);
  assert.equal(activity.at(-1), 'hidden');
});

test("out of sight an agent's page is silent from its first moment, and sounds while a person sees it", () => {
  const onScreen = new Set();
  const power = createBrowserPagePower({ isDisplayed: () => true, isOnScreen: (g) => onScreen.has(g) });
  const page = guest(1);
  power.track(page);
  assert.equal(page.muted, true, 'shown on a phone alone is not seen here');
  power.drive(page)();
  page.play(true);
  page.emit('did-navigate');
  assert.equal(page.muted, true);
  onScreen.add(page);
  power.refresh(page);
  assert.equal(page.muted, false);
  onScreen.delete(page);
  power.refresh(page);
  assert.equal(page.muted, true);
});

function personsPage() {
  const onScreen = new Set();
  const power = createBrowserPagePower({ isDisplayed: (g) => onScreen.has(g), isOnScreen: (g) => onScreen.has(g) });
  const page = guest(1);
  power.track(page);
  onScreen.add(page);
  power.personActs(page);
  page.play(true);
  onScreen.delete(page);
  power.refresh(page);
  return { power, page, onScreen };
}

test('what a person started goes on sounding out of sight, through their own navigations and a takeover', () => {
  const { power, page } = personsPage();
  assert.equal(page.muted, false);
  page.emit('did-navigate');
  page.play(true);
  assert.equal(page.muted, false);
  // A quiet passage: the media plays on.
  page.audible = false;
  page.emit('audio-state-changed');
  power.drive(page)();
  power.othersAct(page);
  assert.equal(page.muted, false);
});

test('after a takeover nothing but what the person started sounds', () => {
  for (const [name, takes] of [
    [
      'a silent page',
      ({ power, page }) => {
        page.play(false);
        power.drive(page)();
      },
    ],
    [
      'a page tapped on a phone',
      ({ power, page }) => {
        page.play(false);
        power.othersAct(page);
      },
    ],
    [
      'another page loaded',
      ({ power, page }) => {
        const release = power.drive(page);
        page.emit('did-navigate');
        release();
      },
    ],
    [
      'another page gone to on the phone',
      ({ power, page }) => {
        power.othersAct(page);
        page.emit('did-navigate');
      },
    ],
    [
      'another video chosen on the phone',
      ({ power, page }) => {
        power.othersAct(page);
        // Still heard for a moment as the next one starts.
        page.emit('media-paused');
      },
    ],
    [
      'the sound stopped by a command',
      ({ power, page }) => {
        const release = power.drive(page);
        page.audible = false;
        page.emit('media-paused');
        release();
      },
    ],
  ]) {
    const taken = personsPage();
    takes(taken);
    taken.page.play(true);
    assert.equal(taken.page.muted, true, name);
  }
});

test("a tab a person's page opens is theirs once seen; one the agent asked the pane for is not", () => {
  const { power, page, onScreen } = personsPage();
  assert.equal(power.isPersons(page), true);
  const popup = guest(2);
  power.personActs(popup);
  power.track(popup);
  assert.equal(popup.muted, true, 'not before it was seen');
  const asked = guest(3);
  power.opensForAgent(asked);
  power.track(asked);
  power.personActs(asked, true);
  for (const each of [popup, asked]) {
    onScreen.add(each);
    power.refresh(each);
    onScreen.delete(each);
    power.refresh(each);
  }
  assert.deepEqual([popup.muted, asked.muted], [false, true]);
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
  h.power.live(h.page('call', 10));
  h.run(h.origin + IDLE_RELEASE_MS - 1_000);
  assert.deepEqual(h.unloaded, [], 'not idle long enough');
  h.run(h.origin + IDLE_RELEASE_MS + 60_000);
  assert.deepEqual(h.unloaded, ['idle']);
});

test('what the person plays out of sight keeps its session through a silence, and for the idle time after it ends', (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: Date.now() });
  const h = harness();
  const plays = ['quiet', 'ended', 'paused', 'agents'].map((sessionId, index) => {
    const g = h.page(sessionId, index + 1);
    if (sessionId !== 'agents') h.power.personActs(g);
    h.displayed.add(g);
    h.power.refresh(g);
    g.play(true);
    h.displayed.delete(g);
    h.power.refresh(g);
    return g;
  });
  const [quiet, ended, paused] = plays;
  t.mock.timers.tick(IDLE_RELEASE_MS);
  paused.play(false);
  t.mock.timers.tick(IDLE_RELEASE_MS);
  // It buffers: nothing is heard, and its media plays on.
  quiet.audible = false;
  quiet.emit('audio-state-changed');
  // Between two songs.
  ended.play(false);
  h.run(Date.now() + 1_000);
  assert.deepEqual(h.unloaded.splice(0), ['paused', 'agents']);
  t.mock.timers.tick(IDLE_RELEASE_MS);
  h.run(Date.now());
  assert.equal(h.unloaded.includes('ended'), true);
  assert.equal(h.unloaded.includes('quiet'), false);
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
