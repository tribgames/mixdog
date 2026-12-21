import assert from 'node:assert/strict';
import test from 'node:test';

const writes = [];
let stored = null;
globalThis.window = {
  location: { pathname: '/index.html', protocol: 'file:', hostname: '', origin: 'null' },
  localStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
  mixdogDesktop: {
    bootContext: { bootId: 'test-boot' },
    readRendererCache: () => stored,
    writeRendererCache: (_name, text) => {
      writes.push(text);
      stored = text;
    },
  },
  addEventListener: () => {},
  setTimeout: (...args) => globalThis.setTimeout(...args),
  clearTimeout: (...args) => globalThis.clearTimeout(...args),
};
const { readCachedSessionCatalog, scheduleCachedSessionCatalogWrite } = await import('./session-catalog-cache.ts');

test('the desktop hands a changed catalog to main at once, and one that changes no kept field not at all', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const row = { id: 's1', title: 'A', activityAt: 7 };
  scheduleCachedSessionCatalogWrite([row]);
  assert.equal(writes.length, 1, 'nothing waits in the renderer for a quit to lose');
  t.mock.timers.tick(60_000);
  scheduleCachedSessionCatalogWrite([row]);
  scheduleCachedSessionCatalogWrite([{ ...row, working: true }]);
  assert.equal(writes.length, 1, 'neither the clock nor a live flag the cache does not keep is a change');
  scheduleCachedSessionCatalogWrite([{ ...row, title: 'B' }]);
  assert.equal(writes.length, 2);
  assert.equal(readCachedSessionCatalog()[0].title, 'B');
});
