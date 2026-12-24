import assert from 'node:assert/strict';
import test from 'node:test';
import { readCachedProjectCatalog, writeCachedProjectCatalog } from './project-catalog-cache.ts';
import {
  readCachedSessionCatalog,
  scheduleCachedSessionCatalogWrite,
  flushCachedSessionCatalogWrite,
} from './session-catalog-cache.ts';
import { readCachedModelCatalog, writeCachedModelCatalog } from './model-catalog-cache.ts';
import { catalogStorageScope } from './catalog-storage-scope.ts';

const originalWindow = globalThis.window;
const storage = new Map();
function route(pathname, protocol = 'https:') {
  globalThis.window = {
    location: { pathname, protocol, origin: 'https://relay.test' },
    localStorage: {
      getItem: (key) => storage.get(key) ?? null,
      setItem: (key, value) => storage.set(key, value),
    },
    setTimeout,
    clearTimeout,
  };
}
test.beforeEach(() => {
  storage.clear();
  route('/d/device-a/');
});
test.afterEach(() => {
  flushCachedSessionCatalogWrite();
  globalThis.window = originalWindow;
});

const catalogs = [
  {
    name: 'projects',
    write: () => writeCachedProjectCatalog([{ path: 'C:/private', name: 'A' }]),
    read: () => readCachedProjectCatalog(),
  },
  {
    name: 'models',
    write: () => writeCachedModelCatalog([{ provider: 'private', model: 'A' }]),
    read: () => readCachedModelCatalog().models,
  },
];

for (const catalog of catalogs) {
  test(`${catalog.name} stay isolated across device and server identities`, () => {
    catalog.write();
    const expected = catalog.read();
    assert.equal(expected.length, 1);
    route('/d/device-b/');
    assert.deepEqual(catalog.read(), []);
    route('/d/device-a/');
    storage.set('mixdog.remote-server', 'https://other-relay.test');
    assert.deepEqual(catalog.read(), []);
    storage.delete('mixdog.remote-server');
    assert.deepEqual(catalog.read(), expected);
  });

  test(`${catalog.name} never adopt unscoped legacy data into a remote device`, () => {
    route('/', 'file:');
    catalog.write();
    const expected = catalog.read();
    route('/d/device-a/');
    assert.deepEqual(catalog.read(), []);
    route('/', 'file:');
    assert.deepEqual(catalog.read(), expected);
  });
}

test('the kept model catalog states audio and video input as it was told', () => {
  writeCachedModelCatalog([
    { provider: 'private', model: 'A', supportsAudioInput: true, supportsVideoInput: false },
    { provider: 'private', model: 'B' },
  ]);
  const media = readCachedModelCatalog().models.map((row) => [row.supportsAudioInput, row.supportsVideoInput]);
  assert.deepEqual(media, [
    [true, false],
    [undefined, undefined],
  ]);
});

test('delayed session persistence retains the scope that scheduled it', () => {
  scheduleCachedSessionCatalogWrite([{ id: 'session_a', title: 'A' }]);
  route('/d/device-b/');
  flushCachedSessionCatalogWrite();
  assert.deepEqual(readCachedSessionCatalog(), []);
  route('/d/device-a/');
  assert.equal(readCachedSessionCatalog()[0].title, 'A');
});

test('the cached session catalog keeps the mark the sidebar hides a worker session by', () => {
  scheduleCachedSessionCatalogWrite([
    { id: 'session_lead', title: 'Lead' },
    { id: 'session_worker', title: 'Worker', agentSession: true },
  ]);
  flushCachedSessionCatalogWrite();
  assert.deepEqual(
    readCachedSessionCatalog().map((row) => [row.id, row.agentSession]),
    [
      ['session_lead', undefined],
      ['session_worker', true],
    ]
  );
});

test('a cached session catalog written without that mark is not painted', () => {
  route('/', 'file:');
  scheduleCachedSessionCatalogWrite([{ id: 'session_worker', title: 'Worker', agentSession: true }]);
  flushCachedSessionCatalogWrite();
  const [key] = [...storage.keys()].filter((name) => name.includes('desktop-session-catalog'));
  storage.set(key, JSON.stringify({ version: 1, updatedAt: 1, rows: [{ id: 'session_worker', title: 'Worker' }] }));
  assert.deepEqual(readCachedSessionCatalog(), []);
});

test('bare remote routes use the remembered device, never the desktop namespace', () => {
  route('/');
  const unpaired = catalogStorageScope();
  assert.notEqual(unpaired, 'desktop');
  storage.set('mixdog.remote-device', 'device-a');
  const remembered = catalogStorageScope();
  route('/d/device-a/');
  assert.equal(catalogStorageScope(), remembered);
  assert.notEqual(remembered, unpaired);
});

test('a native desktop dev window on http://localhost counts as desktop, while browsers and remote windows stay remote', () => {
  const localDevWindow = (extra = {}) => {
    globalThis.window = {
      location: { pathname: '/', protocol: 'http:', hostname: 'localhost', origin: 'http://localhost:5173' },
      localStorage: {
        getItem: (key) => storage.get(key) ?? null,
        setItem: (key, value) => storage.set(key, value),
      },
      setTimeout,
      clearTimeout,
      ...extra,
    };
  };

  localDevWindow({ mixdogDesktop: { bootContext: { bootId: 'dev-boot' } } });
  assert.equal(catalogStorageScope(), 'desktop', 'native dev Electron window uses the desktop storage scope');

  localDevWindow({
    mixdogDesktop: { bootContext: { bootId: 'dev-boot' } },
    location: { pathname: '/', protocol: 'http:', hostname: '127.0.0.1', origin: 'http://127.0.0.1:5173' },
  });
  assert.equal(catalogStorageScope(), 'desktop', 'loopback 127.0.0.1 dev Electron window also counts as desktop');

  localDevWindow();
  assert.notEqual(catalogStorageScope(), 'desktop', 'plain browser on localhost stays remote');

  localDevWindow({
    mixdogDesktop: { bootContext: { bootId: 'dev-boot' } },
    mixdogRemoteServer: 'http://localhost:5173',
  });
  assert.notEqual(catalogStorageScope(), 'desktop', 'remote-host Electron window stays remote');

  localDevWindow({
    mixdogDesktop: { bootContext: { bootId: 'dev-boot' } },
    location: { pathname: '/d/device-a/', protocol: 'https:', hostname: 'relay.test', origin: 'https://relay.test' },
  });
  assert.notEqual(catalogStorageScope(), 'desktop', 'relay route stays remote');
});

test('a relay page still reads the catalog it saved before the remote host marker was set', () => {
  storage.set('mixdog.remote-server', 'https://relay.test');
  writeCachedProjectCatalog([{ path: 'C:/private', name: 'A' }]);
  const expected = readCachedProjectCatalog();
  assert.equal(expected.length, 1);
  globalThis.window.mixdogRemoteServer = 'https://host.test';
  assert.deepEqual(readCachedProjectCatalog(), expected);
});

test('a packaged file: window driving a remote host stays remote and never writes to desktop storage', () => {
  const fileRemoteWindow = (server) => {
    globalThis.window = {
      location: { pathname: '/index.html', protocol: 'file:', hostname: '', origin: 'null' },
      localStorage: {
        getItem: (key) => storage.get(key) ?? null,
        setItem: (key, value) => storage.set(key, value),
      },
      mixdogRemoteServer: server,
      mixdogDesktop: { bootContext: { bootId: 'packaged-boot' } },
      setTimeout,
      clearTimeout,
    };
  };

  fileRemoteWindow('https://host-a.test');
  const scopeA = catalogStorageScope();
  assert.notEqual(scopeA, 'desktop', 'file: renderer with mixdogRemoteServer must never count as desktop');

  fileRemoteWindow('https://host-b.test');
  const scopeB = catalogStorageScope();
  assert.notEqual(scopeB, 'desktop');
  assert.notEqual(scopeA, scopeB, 'distinct remote hosts on file: stay isolated');
});
