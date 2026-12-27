import assert from 'node:assert/strict';
import test from 'node:test';
import {
  cookiePartitionKey,
  CookieStorageError,
  createBrowserCookieJar,
  isBrowserInternalCookiePartition,
} from './cookie-jar.ts';

/** A cookie view whose storage answers `sendCommand` with what `answer` returns; `broken` replaces parts of it. */
function viewAnswering(partition, answer, broken = {}) {
  return class {
    webContents = {
      session: partition,
      setWindowOpenHandler() {},
      async loadURL() {},
      isDestroyed: () => false,
      close() {},
      debugger: { attach() {}, sendCommand: async () => answer() },
      ...broken,
    };
  };
}

const PARTITIONED = {
  url: 'https://site.test/',
  name: 'sid',
  secure: true,
  partitionKey: { topLevelSite: 'https://top.test', hasCrossSiteAncestor: true },
};
const fail = (message) => () => {
  throw new Error(message);
};

test('a cookie the browser refuses is told apart from storage that fails before judging it', async (t) => {
  const partition = {};
  const setting = (answer, broken) => {
    const jar = createBrowserCookieJar(partition, async () => viewAnswering(partition, answer, broken));
    t.after(() => jar.dispose());
    return jar.set(PARTITIONED);
  };
  for (const refusal of [() => ({ success: false }), fail('Sanitizing cookie failed')]) {
    await assert.rejects(setting(refusal), (error) => !(error instanceof CookieStorageError));
  }
  const accepted = () => ({ success: true });
  for (const failing of [
    setting(accepted, { session: {} }),
    setting(accepted, { debugger: { attach: fail('private-token') } }),
    setting(accepted, { loadURL: async () => fail('private-token')() }),
    setting(fail('target closed while handling command')),
    setting(fail('Internal error private-token')),
  ]) {
    await assert.rejects(failing, (error) => {
      assert.ok(error instanceof CookieStorageError);
      assert.doesNotMatch(error.message, /private-token/);
      return true;
    });
  }
});

test('exact removal rejects a missing or empty path before opening a cookie target', async () => {
  let opened = 0;
  const jar = createBrowserCookieJar({}, async () => {
    opened++;
    throw new Error('unexpected target');
  });
  try {
    for (const scope of [{}, { path: '' }]) {
      await assert.rejects(jar.removeExact({ name: 'sid', domain: 'example.test', ...scope }), /requires a path/);
    }
    assert.equal(opened, 0);
  } finally {
    await jar.dispose();
  }
});

test('cookie partition validation preserves both identity components and rejects widening inputs', () => {
  for (const hasCrossSiteAncestor of [true, false]) {
    const key = { topLevelSite: 'https://example.test', hasCrossSiteAncestor };
    assert.deepEqual(cookiePartitionKey(key), key);
  }
  assert.equal(cookiePartitionKey(undefined), undefined);
  for (const value of [
    null,
    {},
    [],
    'https://example.test',
    { topLevelSite: 'https://example.test' },
    { topLevelSite: 'https://example.test', hasCrossSiteAncestor: 'false' },
    { topLevelSite: 'https://example.test/path', hasCrossSiteAncestor: true },
    { topLevelSite: 'https://user:private-token@example.test', hasCrossSiteAncestor: true },
    { topLevelSite: 'file:///private-token', hasCrossSiteAncestor: true },
  ]) {
    assert.throws(
      () => cookiePartitionKey(value),
      (error) => {
        assert.match(error.message, /partition identity is invalid/);
        assert.doesNotMatch(error.message, /private-token/);
        return true;
      }
    );
  }
});

test('only valid browser-internal partitions qualify for normal exclusion', () => {
  for (const topLevelSite of ['chrome://whats-new', 'chrome://settings', 'chrome-untrusted://new-tab-page']) {
    const key = { topLevelSite, hasCrossSiteAncestor: true };
    assert.equal(isBrowserInternalCookiePartition(key), true);
    assert.throws(() => cookiePartitionKey(key), /partition identity is invalid/);
  }
  assert.equal(isBrowserInternalCookiePartition(undefined), false);
  for (const topLevelSite of [
    'https://example.test',
    'chrome-extension://extension-id',
    'chrome://whats-new/extra',
    'chrome://user:secret@whats-new',
  ]) {
    assert.equal(isBrowserInternalCookiePartition({ topLevelSite, hasCrossSiteAncestor: true }), false);
  }
  assert.throws(
    () =>
      isBrowserInternalCookiePartition({
        topLevelSite: 'chrome://whats-new',
        hasCrossSiteAncestor: 'true',
      }),
    /partition identity is invalid/
  );
});
