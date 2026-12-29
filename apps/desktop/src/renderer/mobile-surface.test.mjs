import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { JSDOM } from 'jsdom';

const bootSource = readFileSync(new URL('./public/boot.js', import.meta.url), 'utf8');

// Boot observers fire on the teardown mutations once the document is gone, so
// every window disconnects the ones its boot script registered before closing.
const bootObservers = new WeakMap();
function evalBoot(dom) {
  const observers = [];
  const NativeObserver = dom.window.MutationObserver;
  dom.window.MutationObserver = class extends NativeObserver {
    constructor(callback) {
      super(callback);
      observers.push(this);
    }
  };
  bootObservers.set(dom, observers);
  dom.window.eval(bootSource);
}
function closeWindow(dom) {
  for (const observer of bootObservers.get(dom) ?? []) observer.disconnect();
  dom.window.close();
}

test('iOS boot preserves device-width and marks the phone before CSS paint', () => {
  const dom = new JSDOM(
    '<!doctype html><html><head><meta name="viewport" content="width=device-width"></head><body></body></html>',
    { runScripts: 'outside-only', url: 'https://mixdog.test/' }
  );
  Object.defineProperty(dom.window.navigator, 'userAgent', {
    configurable: true,
    value: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15',
  });
  Object.defineProperty(dom.window.navigator, 'maxTouchPoints', {
    configurable: true,
    value: 5,
  });
  try {
    evalBoot(dom);
    assertPhoneBoot(dom, { ios: true });
  } finally {
    closeWindow(dom);
  }
});

function assertPhoneBoot(dom, { ios = false } = {}) {
  const viewport = dom.window.document.querySelector('meta[name="viewport"]');
  assert.match(viewport.getAttribute('content'), /width=device-width/u);
  assert.match(viewport.getAttribute('content'), /minimum-scale=1\.0/u);
  assert.match(viewport.getAttribute('content'), /maximum-scale=1\.0/u);
  assert.match(viewport.getAttribute('content'), /user-scalable=no/u);
  assert.equal(dom.window.document.documentElement.hasAttribute('data-mixdog-mobile-tabs'), true);
  assert.equal(dom.window.document.documentElement.dataset.mixdogProjection, undefined);
  assert.equal(dom.window.document.documentElement.hasAttribute('data-mixdog-ios-web'), ios);
}

test('Android boot preserves device-width like iOS', () => {
  const dom = new JSDOM(
    '<!doctype html><html><head><meta name="viewport" content="width=device-width"></head><body></body></html>',
    { runScripts: 'outside-only', url: 'https://mixdog.test/' }
  );
  Object.defineProperty(dom.window.navigator, 'userAgent', {
    configurable: true,
    value: 'Mozilla/5.0 (Linux; Android 15; Pixel 8) AppleWebKit/537.36 Chrome/131 Mobile',
  });
  try {
    evalBoot(dom);
    assertPhoneBoot(dom);
  } finally {
    closeWindow(dom);
  }
});

test('the entry route names the desktop to ask, by path or by relay cookie', async () => {
  const { REMOTE_PAIRING_STORAGE_KEYS, clearStoredRemotePairing, readRemoteDeviceId } = await import(
    `./remote-pairing-recovery.ts?device=${Date.now()}`
  );
  // An installed web app launches at the route its manifest captured — the one
  // thing an empty storage container knows about the desktop it belongs to.
  assert.equal(readRemoteDeviceId('/d/abc123de/', ''), 'abc123de');
  assert.equal(readRemoteDeviceId('/d/abc123de', ''), 'abc123de');
  assert.equal(readRemoteDeviceId('/d/abc123de/settings', ''), 'abc123de');
  // A navigation that left the route falls back to the cookie the relay set.
  assert.equal(readRemoteDeviceId('/', 'theme=dark; mixdog_device=abc123de'), 'abc123de');
  // The route is a label, not a credential — but a malformed one is refused.
  assert.equal(readRemoteDeviceId('/', 'mixdog_device=../secrets'), '');
  assert.equal(readRemoteDeviceId('/', ''), '');
  // Once the relay set its `__Host-` cookies the plain ones may be of a sibling host: they are not read at all.
  assert.equal(readRemoteDeviceId('/', 'mixdog_device=evil0000; __Host-mixdog_device=abc123de'), 'abc123de');
  assert.equal(readRemoteDeviceId('/', '__Host-mixdog_v=1; mixdog_device=evil0000'), '');

  const cells = new Map([
    [REMOTE_PAIRING_STORAGE_KEYS.token, 'b'.repeat(64)],
    [REMOTE_PAIRING_STORAGE_KEYS.device, 'abc123de'],
  ]);
  // A reset wipes stored credentials AND the route; the entry screen recovers
  // the route from the URL it launched at and asks for a new approval.
  clearStoredRemotePairing({
    removeItem: (key) => {
      cells.delete(key);
    },
  });
  assert.equal(cells.size, 0);
});
