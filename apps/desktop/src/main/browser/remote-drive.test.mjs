import assert from 'node:assert/strict';
import test from 'node:test';
import { setImmediate as flush } from 'node:timers/promises';

import { createBrowserRemoteDrive } from './remote-drive.ts';

function fixture({
  pane = { size: { width: 1200, height: 800 }, zoom: 0.75 },
  unfitted,
  emulated,
  pageSize,
  capturing,
} = {}) {
  const log = [];
  const makeGuest = (id) => ({
    id,
    url: 'https://a.test/',
    destroyed: false,
    isDestroyed() {
      return this.destroyed;
    },
    getURL() {
      return this.url;
    },
    zoom: 1.25,
    getZoomFactor() {
      return this.zoom;
    },
    reload() {
      log.push(['reload', id]);
    },
  });
  const drive = createBrowserRemoteDrive({
    setGeometry: (guest, size, zoom) => log.push(['geometry', guest.id, size, zoom]),
    paneGeometry: () => pane,
    emulate: async (guest, config) => {
      log.push(['emulate', guest.id, config]);
      await emulated;
    },
    fitMetrics: async (guest, viewport) => {
      log.push(['fit', guest.id, viewport]);
    },
    unfitMetrics: async (guest) => {
      log.push(['unfit', guest.id]);
      await unfitted;
    },
    drivingChanged: (sessionId, driving) => log.push(['driving', sessionId, driving]),
    pageSize: () => pageSize,
    capturing,
  });
  return { drive, log, makeGuest, pane };
}

const PHONE = { width: 390, height: 780, deviceScaleFactor: 3 };
const IPHONE_PRESET = {
  width: 390,
  height: 844,
  deviceScaleFactor: 3,
  mobile: true,
  touch: true,
  userAgent: 'iPhone UA',
};

test('a fit lays the phone metrics over the page only: no preset emulation, no reload', async () => {
  const { drive, log, makeGuest } = fixture();
  const guest = makeGuest(1);
  await drive.apply('s', guest, PHONE);
  assert.deepEqual(log, [
    ['driving', 's', true],
    ['geometry', 1, { width: 390, height: 780 }, 1],
    ['fit', 1, PHONE],
  ]);
  assert.equal(drive.driven(guest), true);
  // Re-applied for a new document: no second announcement, still no reload.
  log.length = 0;
  await drive.apply('s', guest, PHONE);
  assert.deepEqual(
    log.map(([kind]) => kind),
    ['geometry', 'fit']
  );

  // The page's zoom before the fit comes back, and its metrics, nothing else.
  log.length = 0;
  await drive.restore(guest);
  assert.deepEqual(log, [
    ['geometry', 1, { width: 1200, height: 800 }, 1.25],
    ['unfit', 1],
    ['driving', 's', false],
  ]);
  assert.equal(drive.driven(guest), false);
  log.length = 0;
  await drive.restore(guest);
  assert.deepEqual(log, [], 'restoring twice changes nothing');
});

test('a pane preset or zoom chosen during the fit wins when it ends', async () => {
  const { drive, log, makeGuest, pane } = fixture();
  const guest = makeGuest(1);
  await drive.configurePane(guest, IPHONE_PRESET);
  assert.deepEqual(log, [['emulate', 1, IPHONE_PRESET]]);
  await drive.apply('s', guest, PHONE);
  log.length = 0;
  const desktop = { width: null, height: null, deviceScaleFactor: 1, mobile: false, touch: false, userAgent: null };
  await drive.configurePane(guest, desktop);
  pane.zoom = 0.5;
  assert.deepEqual(log, [], 'the pane choice waits while the phone drives');

  await drive.restore(guest);
  assert.deepEqual(log, [
    ['geometry', 1, { width: 1200, height: 800 }, 0.5],
    ['unfit', 1],
    ['emulate', 1, desktop],
    ['driving', 's', false],
  ]);
  assert.equal(log.filter(([kind]) => kind === 'reload').length, 0);
});

test('a page driven again before it answered keeps the pane preset waiting for the end of that drive', async () => {
  const answer = Promise.withResolvers();
  const { drive, log, makeGuest } = fixture({ unfitted: answer.promise });
  const guest = makeGuest(1);
  await drive.apply('s', guest, PHONE);
  await drive.configurePane(guest, IPHONE_PRESET);
  const restored = drive.restore(guest);
  await drive.apply('s', guest, PHONE);
  log.length = 0;
  answer.resolve();
  await restored;
  assert.deepEqual(log, [], 'the phone still drives');
  await drive.restore(guest);
  assert.deepEqual(
    log.filter(([kind]) => kind === 'emulate' || kind === 'driving'),
    [
      ['emulate', 1, IPHONE_PRESET],
      ['driving', 's', false],
    ]
  );
});

test('a page without pane choices gets its own zoom back; a destroyed page only ends the drive', async () => {
  const { drive, log, makeGuest } = fixture({ pane: {} });
  const guest = makeGuest(1);
  await drive.apply('s', guest, PHONE);
  log.length = 0;
  await drive.restore(guest);
  assert.deepEqual(log, [
    ['geometry', 1, undefined, 1.25],
    ['unfit', 1],
    ['driving', 's', false],
  ]);

  const gone = makeGuest(2);
  await drive.apply('s', gone, PHONE);
  gone.destroyed = true;
  log.length = 0;
  await drive.restore(gone);
  assert.deepEqual(log, [['driving', 's', false]]);
});

test('a page no pane has gets back the size it had, and its own zoom when its pane is gone', async () => {
  const { drive, log, makeGuest, pane } = fixture({ pane: { zoom: 0.75 }, pageSize: { width: 1000, height: 600 } });
  const guest = makeGuest(1);
  await drive.apply('s', guest, PHONE);
  pane.zoom = undefined;
  log.length = 0;
  await drive.restore(guest);
  assert.deepEqual(log[0], ['geometry', 1, { width: 1000, height: 600 }, 1.25]);
});

test('nothing is laid out while a screenshot would put the former size back; then only what is wanted by then', async () => {
  const shots = [];
  const { drive, log, makeGuest } = fixture({ capturing: () => shots[0]?.promise });
  const guest = makeGuest(1);
  await drive.apply('s', guest, PHONE);
  log.length = 0;
  shots.push(Promise.withResolvers(), Promise.withResolvers());
  const restored = drive.restore(guest);
  const fitted = drive.apply('s', guest, { ...PHONE, width: 360 });
  const ended = drive.restore(guest);
  await drive.configurePane(guest, IPHONE_PRESET);
  shots.shift().resolve();
  await flush();
  assert.deepEqual([log, drive.driven(guest)], [[], true], 'the page is still the phone’s: its pane waits');
  shots.shift().resolve();
  await Promise.all([restored, fitted, ended]);
  assert.deepEqual(
    log.map(([kind]) => kind),
    ['geometry', 'unfit', 'emulate', 'driving']
  );
  assert.equal(drive.driven(guest), false);
});

test('a preset still being applied when a phone comes does not end over its fit', async () => {
  const applied = Promise.withResolvers();
  const { drive, log, makeGuest } = fixture({ emulated: applied.promise });
  const guest = makeGuest(1);
  const preset = drive.configurePane(guest, IPHONE_PRESET);
  await drive.apply('s', guest, PHONE);
  log.length = 0;
  applied.resolve();
  await preset;
  assert.deepEqual(log.at(-1), ['fit', 1, PHONE]);
});
