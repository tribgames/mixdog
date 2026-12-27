import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { createInterceptTable, registerSession } from './session.ts';

function harness(overrides = {}, failing = {}) {
  const handlers = new Map();
  const puts = [];
  const sends = [];
  const connection = {
    request: async (method, params) => {
      puts.push({ method, params });
      return {};
    },
    handleRequest: (method, handler) => handlers.set(method, handler),
  };
  const guest = { getURL: () => 'https://a.example/', isDestroyed: () => false };
  const state = { pageId: 'p1', documentGeneration: 1, cdpSessions: new Map() };
  const cdp = {
    call: async (_guest, method, params) => {
      sends.push({ method, params });
      if (failing[method]) throw failing[method];
      if (method === 'Page.addScriptToEvaluateOnNewDocument') return { identifier: `id${sends.length}` };
      if (method === 'Performance.getMetrics') return { metrics: [{ name: 'Nodes', value: 5 }] };
      return {};
    },
  };
  const ctx = {
    page: (pageId) => (pageId === 'p1' ? { guest, state } : undefined),
    session: () => undefined,
    cdp,
    events: { flush: () => {}, facts: (pageId) => ({ pageId, seq: 1 }) },
    redactKnown: (_pageId, text) => text,
    isEngineMode: () => true,
  };
  const jar = { calls: [], cookies: [] };
  const traces = new Map();
  const invalidated = [];
  const downloads = [];
  const deps = {
    partitionSession: {
      cookies: {
        get: async (filter) => {
          jar.calls.push(['get', filter]);
          return jar.cookies;
        },
        set: async (details) => jar.calls.push(['set', details]),
        remove: async (url, name) => jar.calls.push(['remove', url, name]),
      },
    },
    urlPolicy: () => ({ allowPrivateNetwork: false, allowedDomains: [] }),
    evaluate: async () => undefined,
    invalidateInteractionState: (g) => invalidated.push(g),
    intercept: createInterceptTable(),
    applyFetchPatterns: async () => {},
    tracesByGuest: {
      get: (g) => traces.get(g),
      set: (g, v) => traces.set(g, v),
      has: (g) => traces.has(g),
      delete: (g) => traces.delete(g),
    },
    pause: (ms, signal) =>
      new Promise((resolve, reject) => {
        const timer = setTimeout(resolve, ms);
        signal?.addEventListener('abort', () => {
          clearTimeout(timer);
          reject(signal.reason);
        });
      }),
    emulation: { applyAgent: async () => null },
    downloads: () => downloads,
    ...overrides,
  };
  registerSession(connection, ctx, deps);
  const call = (method, params) => handlers.get(method)(params, new AbortController().signal);
  return { call, jar, sends, puts, guest, state, deps, traces, invalidated, downloads };
}

const cookie = (name, value = 'secret-value') => ({
  name,
  value,
  domain: 'a.example',
  path: '/',
  secure: true,
  httpOnly: true,
  session: true,
  sameSite: 'lax',
});

test('cookies get lists metadata with every value masked, filtered by name and capped', async () => {
  const h = harness();
  h.jar.cookies = Array.from({ length: 250 }, (_, index) => cookie(`c${index}`));
  const out = await h.call('host/browser/cookies', { pageId: 'p1', op: 'get', name: 'c1' });
  assert.equal(out.cookies.length, 200);
  assert.equal(out.total, 250);
  assert.ok(out.cookies.every((entry) => entry.value === '[REDACTED]'));
  assert.deepEqual(h.jar.calls[0], ['get', { url: 'https://a.example/', name: 'c1' }]);
  assert.ok(!JSON.stringify(out).includes('secret-value'));
});

test('cookies set, delete and clear act on the partition and refuse a stale expect before touching it', async () => {
  const h = harness();
  await h.call('host/browser/cookies', {
    pageId: 'p1',
    op: 'set',
    urls: ['https://b.example/x'],
    cookie: { name: 'k', value: 'v', sameSite: 'Strict', secure: true, path: '/x' },
  });
  assert.deepEqual(h.jar.calls[0], [
    'set',
    { url: 'https://b.example/x', name: 'k', value: 'v', path: '/x', secure: true, sameSite: 'strict' },
  ]);
  await assert.rejects(
    h.call('host/browser/cookies', { pageId: 'p1', op: 'set', cookie: { name: 'k', value: 'v', sameSite: 'bad' } }),
    /sameSite must be/
  );
  await assert.rejects(h.call('host/browser/cookies', { pageId: 'p1', op: 'delete' }), /requires name/);
  await h.call('host/browser/cookies', { pageId: 'p1', op: 'delete', name: 'k' });
  assert.deepEqual(h.jar.calls.at(-1), ['remove', 'https://a.example/', 'k']);

  h.jar.cookies = [cookie('x'), cookie('y')];
  const cleared = await h.call('host/browser/cookies', { pageId: 'p1', op: 'clear' });
  assert.equal(cleared.cookies.length, 2);
  assert.deepEqual(h.jar.calls.filter((entry) => entry[0] === 'remove').slice(-2), [
    ['remove', 'https://a.example/', 'x'],
    ['remove', 'https://a.example/', 'y'],
  ]);

  const before = h.jar.calls.length;
  await assert.rejects(
    h.call('host/browser/cookies', { pageId: 'p1', op: 'clear', expect: { documentId: 'p1:0' } }),
    (error) => error.code === -32010
  );
  assert.equal(h.jar.calls.length, before);
});

test('storage masks sensitive keys, and only a write invalidates refs', async () => {
  const h = harness({
    evaluate: async (_guest, script) => {
      if (script.includes('const key = ""')) {
        return {
          total: 2,
          entries: [
            ['theme', 'dark'],
            ['access_token', 'abc'],
          ],
          omitted: 0,
        };
      }
      return 'abc';
    },
  });
  const listed = await h.call('host/browser/storage', { pageId: 'p1', op: 'get', area: 'local' });
  assert.deepEqual(listed.entries.entries, [
    ['theme', 'dark'],
    ['access_token', '[REDACTED]'],
  ]);
  const one = await h.call('host/browser/storage', { pageId: 'p1', op: 'get', area: 'session', key: 'password' });
  assert.equal(one.entries, '[REDACTED]');
  assert.equal(h.invalidated.length, 0);
  const set = await h.call('host/browser/storage', {
    pageId: 'p1',
    op: 'set',
    area: 'local',
    key: 'token',
    value: 'zzz',
  });
  assert.equal(set.entries, '[REDACTED]');
  assert.equal(h.invalidated.length, 1);
  await assert.rejects(h.call('host/browser/storage', { pageId: 'p1', op: 'set', area: 'local' }), /requires key/);
  await assert.rejects(
    h.call('host/browser/storage', { pageId: 'p1', op: 'get', area: 'cache' }),
    (error) => error.code === -32602
  );
});

test('downloads list what changed since, and take hands the file over as a blob', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-dl-'));
  try {
    const path = join(dir, 'a.txt');
    writeFileSync(path, 'hello');
    const entry = (id, state, extra = {}) => ({
      id,
      file: `${id}.txt`,
      path,
      url: 'https://a.example/f?token=abcdef123456789012345678',
      mimeType: 'text/plain',
      state,
      received: 5,
      total: 5,
      startedAt: 100,
      ...extra,
    });
    const h = harness();
    h.downloads.push(entry('d2', 'in_progress', { startedAt: 300 }), entry('d1', 'completed', { completedAt: 200 }));
    const all = await h.call('host/browser/downloads', { sessionId: 's1', op: 'list' });
    assert.equal(all.items.length, 2);
    const since = await h.call('host/browser/downloads', { sessionId: 's1', op: 'list', since: 250 });
    assert.deepEqual(
      since.items.map((item) => item.id),
      ['d2']
    );
    await assert.rejects(
      h.call('host/browser/downloads', { sessionId: 's1', op: 'take', id: 'd2' }),
      /wait for completion/
    );
    await assert.rejects(
      h.call('host/browser/downloads', { sessionId: 's1', op: 'take', id: 'd9' }),
      /unknown download d9/
    );
    await assert.rejects(h.call('host/browser/downloads', { op: 'list' }), (error) => error.code === -32602);
    const taken = await h.call('host/browser/downloads', { sessionId: 's1', op: 'take' });
    assert.equal(taken.items[0].id, 'd1');
    h.downloads[1].mimeType = 'application/octet-stream';
    h.downloads[1].file = 'report.pdf';
    assert.equal(
      (await h.call('host/browser/downloads', { sessionId: 's1', op: 'take', id: 'd1' })).items[0].mimeType,
      'application/pdf'
    );
    assert.deepEqual(taken.blob, { digest: `sha256:${createHash('sha256').update('hello').digest('hex')}`, size: 5 });
    assert.equal(h.puts[0].method, 'blob/put');
    assert.equal(Buffer.from(h.puts[0].params.bytesB64, 'base64').toString(), 'hello');
    assert.ok(!JSON.stringify(taken.items).includes('abcdef123456789012345678'));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
