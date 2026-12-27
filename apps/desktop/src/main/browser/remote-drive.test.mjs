import assert from 'node:assert/strict';
import test from 'node:test';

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

test('a page no pane has gets back the size it had, and its own zoom when its pane is gone', async () => {
  const { drive, log, makeGuest, pane } = fixture({ pane: { zoom: 0.75 }, pageSize: { width: 1000, height: 600 } });
  const guest = makeGuest(1);
  await drive.apply('s', guest, PHONE);
  pane.zoom = undefined;
  log.length = 0;
  await drive.restore(guest);
  assert.deepEqual(log[0], ['geometry', 1, { width: 1000, height: 600 }, 1.25]);
});
