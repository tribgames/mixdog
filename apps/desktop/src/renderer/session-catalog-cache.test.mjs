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

test('the desktop hands each catalog to main at once, and unchanged rows are unchanged bytes', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const rows = [{ id: 's1', title: 'A', activityAt: 7 }];
  scheduleCachedSessionCatalogWrite(rows);
  assert.equal(writes.length, 1, 'nothing waits in the renderer for a quit to lose');
  t.mock.timers.tick(60_000);
  scheduleCachedSessionCatalogWrite(rows);
  assert.equal(writes[1], writes[0], 'the clock moving changes no byte');
  assert.equal(readCachedSessionCatalog()[0].title, 'A');
});
