import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';

// Loaded with the page windows, and never called here.
registerHooks({
  resolve: (specifier, context, next) =>
    specifier === 'electron'
      ? {
          url: `data:text/javascript,${[
            'app',
            'BaseWindow',
            'BrowserWindow',
            'screen',
            'session',
            'WebContentsView',
            'webContents',
          ]
            .map((name) => `export const ${name}={};`)
            .join('')}`,
          shortCircuit: true,
        }
      : next(specifier, context),
});

const { createBrowserRemoteDrive } = await import('./remote-drive.ts');

function fixture({
  pane = { size: { width: 1200, height: 800 }, zoom: 0.75 },
  unfitted,
  emulated,
  pageSize,
  capturing,
  parkedPixelRatio = null,
  mobile,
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
  const drive = createBrowserRemoteDrive(
    {
      setGeometry: (guest, size, zoom) => {
        guest.zoom = zoom;
        log.push(['geometry', guest.id, size, zoom]);
      },
      paneGeometry: () => pane,
      emulate: async (guest, config) => {
        log.push(['emulate', guest.id, config]);
        await emulated;
      },
      fitMetrics: async (guest, viewport, frame) => {
        log.push(['fit', guest.id, viewport, frame]);
      },
      unfitMetrics: async (guest) => {
        log.push(['unfit', guest.id]);
        await unfitted;
      },
      drivingChanged: (sessionId, driving) => log.push(['driving', sessionId, driving]),
      pageSize: () => pageSize,
      capturing,
      mobile,
    },
    () => parkedPixelRatio
  );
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
    ['fit', 1, PHONE, PHONE],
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

test('a page only the phone sees has every pixel of its screen, laid out as wide as before', async () => {
  const { drive, log, makeGuest } = fixture({ parkedPixelRatio: 1.5 });
  const guest = makeGuest(1);
  await drive.apply('s', guest, PHONE);
  const zoomed = [
    ['geometry', 1, { width: 780, height: 1560 }, 2],
    ['fit', 1, { width: 780, height: 1560, deviceScaleFactor: 1.5 }, PHONE],
  ];
  assert.deepEqual(log.splice(0).slice(1), zoomed);

  // An agent's own metrics get the size they ask for, until they are cleared.
  drive.emulated(guest);
  assert.deepEqual(log.splice(0), [['geometry', 1, { width: 390, height: 780 }, 1]]);
  await drive.cleared(guest);
  assert.deepEqual(log.splice(0), zoomed);

  await drive.restore(guest);
  assert.deepEqual(log.splice(0)[0], ['geometry', 1, { width: 1200, height: 800 }, 1.25]);
  drive.emulated(guest);
  await drive.cleared(guest);
  assert.deepEqual(log, [], 'no phone drives the page');
});

test('a page emulated as a mobile one, which no zoom widens, is fitted without', async () => {
  const { drive, log, makeGuest } = fixture({ parkedPixelRatio: 1.5, mobile: () => true });
  await drive.apply('s', makeGuest(1), PHONE);
  assert.deepEqual(log.slice(1), [
    ['geometry', 1, { width: 390, height: 780 }, 1],
    ['fit', 1, PHONE, PHONE],
  ]);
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
