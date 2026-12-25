import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';
import { createBrowserDisplayTracking } from './display-tracking.ts';
import { createBrowserHostDisplayMethods } from './host-methods.ts';

function fakeGuest(offscreen = false) {
  const guest = new EventEmitter();
  guest.id = 1;
  guest.log = [];
  guest.throttled = undefined;
  guest.isDestroyed = () => false;
  guest.isCrashed = () => false;
  guest.isOffscreen = () => offscreen;
  guest.setBackgroundThrottling = (value) => {
    guest.throttled = value;
    guest.log.push(`throttle:${value}`);
  };
  if (offscreen) {
    let painting = true;
    guest.startPainting = () => {
      painting = true;
      guest.log.push('start');
    };
    guest.stopPainting = () => {
      painting = false;
      guest.log.push('stop');
    };
    guest.isPainting = () => painting;
    guest.getFrameRate = () => 60;
    guest.invalidate = () => guest.log.push('invalidate');
  }
  return guest;
}

function fixture(offscreen = false) {
  const guest = fakeGuest(offscreen);
  const sessions = {
    guestForSession: (sessionId, id) => (sessionId === 's' && id === guest.id ? guest : null),
    sessionIdForGuest: (candidate) => (candidate === guest ? 's' : undefined),
    currentGuest: (sessionId) => (sessionId === 's' ? guest : null),
    visibleGuests: (sessionId) => (sessionId === 's' ? [guest] : []),
    backgroundPages: () => new Map(),
  };
  return { guest, sessions, display: createBrowserDisplayTracking(sessions) };
}

test('a panel report runs the page until it is withdrawn or the page dies', () => {
  const { guest, display } = fixture();
  display.track(guest);
  assert.equal(guest.throttled, true);
  display.setPanelActive(guest, true);
  assert.equal(guest.throttled, false);
  guest.emit('destroyed');
  assert.equal(display.power.isActive(guest), false);
});

test('native and remote displays run the session page until released', () => {
  const { guest, display } = fixture();
  display.track(guest);
  display.setNativeShown('s', guest);
  assert.equal(guest.throttled, false);
  display.setNativeShown('s', null);
  assert.equal(guest.throttled, true);
  display.setRemoteViewing('s', true);
  assert.equal(display.isRemoteViewing('s'), true);
  assert.equal(guest.throttled, false);
  display.release('s');
  assert.equal(display.isRemoteViewing('s'), false);
  assert.equal(display.power.isActive(guest), false);
});

test('offscreen guest stops painting when active without pixels and resumes with a fresh paint', () => {
  const { guest, display } = fixture(true);
  display.track(guest);
  assert.deepEqual(guest.log, ['throttle:true', 'stop']);

  display.setPanelActive(guest, true, true);
  assert.deepEqual(guest.log.slice(2), ['throttle:false', 'start', 'invalidate']);

  display.setPanelActive(guest, true, false);
  assert.deepEqual(guest.log.slice(5), ['stop']);
  assert.equal(guest.throttled, false);
  assert.equal(display.power.isActive(guest), true);
  assert.equal(display.isShown(guest), true);
  assert.equal(display.shownBy(guest), 'panel');

  display.setPanelActive(guest, true, false);
  assert.equal(guest.log.length, 6, 'idempotent while already stopped');

  display.setPanelActive(guest, true, true);
  assert.deepEqual(guest.log.slice(6), ['start', 'invalidate']);

  display.setPanelActive(guest, true, false);
  display.setPanelActive(guest, false, false);
  assert.deepEqual(guest.log.slice(8), ['stop', 'throttle:true']);
  assert.equal(display.power.isActive(guest), false);
  assert.equal(display.isShown(guest), false);
});

test('direct mount without pixels, drive, remote viewer, and inactive-with-pixels transitions', () => {
  const { guest, display } = fixture(true);
  display.track(guest);
  guest.log.length = 0;

  display.setPanelActive(guest, true, false);
  assert.deepEqual(guest.log, ['throttle:false']);

  const releaseDrive = display.power.drive(guest);
  assert.deepEqual(guest.log.slice(1), ['start', 'invalidate']);
  releaseDrive();
  assert.deepEqual(guest.log.slice(3), ['stop']);
  assert.equal(guest.throttled, false);

  display.setRemoteViewing('s', true);
  assert.equal(display.shownBy(guest), 'panel');
  assert.deepEqual(guest.log.slice(4), ['start', 'invalidate']);
  display.setRemoteViewing('s', false);
  assert.deepEqual(guest.log.slice(6), ['stop']);
  assert.equal(display.power.isActive(guest), true);

  display.setPanelActive(guest, false, true);
  assert.deepEqual(guest.log.slice(7), ['throttle:true']);
  assert.equal(display.power.isActive(guest), false);
});

test('setGuestActive splits logical activity from offscreen painting and keeps non-offscreen views untouched', () => {
  const { guest, sessions, display } = fixture(true);
  display.track(guest);
  const events = [];
  const methods = createBrowserHostDisplayMethods({
    sessions,
    displayTextures: { setPanelActive: (_g, active) => events.push(`textures:${active}`) },
    presentationReads: { release: (owner) => events.push(`reads:${owner}`) },
    pageSurface: { releasePixels: (owner) => events.push(`surface:${owner}`) },
    remoteDrive: {},
    nativeViews: null,
    fullscreen: null,
    display,
    pageIdentity: {},
    pagePreviews: {},
  });

  guest.log.length = 0;
  methods.setGuestActive('s', 1, true);
  assert.deepEqual(guest.log, ['throttle:false', 'start', 'invalidate', 'invalidate']);

  events.length = 0;
  guest.log.length = 0;
  methods.setGuestActive('s', 1, true, false);
  assert.deepEqual(guest.log, ['stop']);
  assert.deepEqual(events, ['textures:false', 'reads:s', 'surface:s']);
  assert.equal(display.power.isActive(guest), true);
  assert.equal(display.isShown(guest), true);

  events.length = 0;
  guest.log.length = 0;
  methods.setGuestActive('s', 1, true, true);
  assert.deepEqual(events, ['textures:true']);
  assert.deepEqual(guest.log, ['start', 'invalidate', 'invalidate']);

  const native = fixture(false);
  native.display.track(native.guest);
  native.display.setPanelActive(native.guest, true, false);
  assert.deepEqual(native.guest.log, ['throttle:true', 'throttle:false']);
});
