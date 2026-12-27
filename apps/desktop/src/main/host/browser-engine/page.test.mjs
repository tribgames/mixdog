import assert from 'node:assert/strict';
import { test } from 'node:test';

import { registerPage } from './page.ts';

const DOC = 'p1:1';

function harness({ policy, loadURL, dialog = null } = {}) {
  const handlers = new Map();
  const log = [];
  const sent = [];
  const extracted = [];
  const connection = {
    request: async () => ({}),
    handleRequest: (method, handler) => handlers.set(method, handler),
  };
  const guest = {
    getURL: () => 'https://a.example/',
    getTitle: () => 'A',
    isDestroyed: () => false,
    isLoading: () => false,
    stop: () => log.push('stop'),
    reload: () => log.push('reload'),
    loadURL: (url) => {
      log.push(`load ${url}`);
      return loadURL ? loadURL(url) : Promise.resolve();
    },
    navigationHistory: {
      canGoBack: () => true,
      canGoForward: () => false,
      goBack: () => log.push('back'),
      goForward: () => log.push('forward'),
    },
  };
  const state = {
    pageId: 'p1',
    documentGeneration: 1,
    cdpSessions: new Map([['s1', { type: 'iframe', frameId: 'f1' }]]),
    pendingDialog: dialog,
    openedPopups: [],
  };
  let revisions = 0;
  const ctx = {
    page: (id) => (id === 'p1' ? { guest, state } : undefined),
    session: () => undefined,
    cdp: {
      guestDebugger: async () => ({}),
      releaseObject: (_g, objectId) => log.push(`release ${objectId}`),
      call: async (_guest, method, params, _signal, options = {}) => {
        options.beforeDispatch?.();
        sent.push({ method, params, options });
        return ctx.replies[method]?.(params) ?? {};
      },
    },
    replies: {},
    events: {
      flush: (id) => log.push(`flush ${id}`),
      facts: (id) => ({ pageId: id, seq: 1 }),
    },
    redactKnown: (_id, text) => text,
    isEngineMode: () => true,
  };
  const host = {
    store: { invalidateInteraction: () => log.push('invalidate'), for: () => ({ networkFailures: [] }) },
    urls: {
      validatedAgentUrl: async (raw, link) => {
        log.push(`admit ${raw}${link ? ` link:${link.from_domain}` : ''}`);
        if (policy) throw new Error(policy);
        return raw.startsWith('http') ? raw : `https://${raw}/`;
      },
    },
    documents: {
      readPage: async (_guest, _query, maxChars, offset) => ({
        url: 'u',
        title: 't',
        text: 'hello'.slice(offset, offset + maxChars),
        total: 5,
        unfilteredTotal: 5,
        offset: Math.min(offset, 5),
      }),
      extractPage: async (...args) => {
        extracted.push(args.slice(1, 4));
        return { rows: [{ text: 'x' }], total: 3, columns: '' };
      },
      renderCheckpoint: async () => true,
      revision: async () => `0:1:1:1:0:0:${++revisions * 4}:0`,
      collect: Object.assign(async () => [], {
        byFrame: async (_g, expression) =>
          expression.includes('readyState')
            ? [
                ['f0', { url: 'https://a.example/' }],
                ['f1', { url: 'https://b.example/' }],
              ]
            : [
                ['f0', 'main'],
                ['f1', 'inner'],
              ],
      }),
    },
    handleDialog: async (_g, accept, promptText, _s, before) => {
      before?.();
      log.push(`answer ${accept} ${promptText}`);
    },
    downloadsForSession: () => [],
    sessionIdOf: () => 'sess',
    isBackground: () => false,
    consoleFloor: () => 42,
  };
  registerPage(connection, ctx, host);
  const call = (method, params) => handlers.get(`host/browser/page/${method}`)(params, new AbortController().signal);
  return { call, log, sent, ctx, state, host, extracted };
}

test('navigate to a url the policy refuses is -32015 with the reason, and nothing loads', async () => {
  const h = harness({ policy: 'navigation to private address is blocked' });
  await assert.rejects(
    h.call('navigate', { pageId: 'p1', kind: 'url', url: 'http://10.0.0.1/', expect: { documentId: DOC } }),
    (e) => e.code === -32015 && e.data.reason === 'navigation to private address is blocked'
  );
  assert.equal(
    h.log.some((l) => l.startsWith('load')),
    false
  );
});

test('navigate loads the admitted url once the expect still holds, and invalidates the refs', async () => {
  const h = harness();
  const result = await h.call('navigate', {
    pageId: 'p1',
    kind: 'url',
    url: 'example.org',
    expect: { documentId: DOC },
  });
  assert.deepEqual(
    h.log.filter((l) => l !== 'flush p1'),
    ['admit example.org', 'invalidate', 'load https://example.org/']
  );
  assert.equal(result.facts.pageId, 'p1');
});

test('navigate whose expect moved between the admission and the load is -32010 and does not load', async () => {
  const h = harness();
  h.ctx.cdp.guestDebugger = async () => {
    h.state.documentGeneration += 1;
    return {};
  };
  await assert.rejects(
    h.call('navigate', { pageId: 'p1', kind: 'url', url: 'example.org', expect: { documentId: DOC } }),
    (e) => e.code === -32010 && e.data.reason === 'document'
  );
  assert.equal(
    h.log.some((l) => l.startsWith('load')),
    false
  );
});

test('a mail link is handed to the policy as a link of its own host', async () => {
  const h = harness();
  await h.call('navigate', {
    pageId: 'p1',
    kind: 'url',
    url: 'https://m.example/verify?t=1',
    mailLink: { url: 'https://m.example/verify?t=1', expiresAt: Date.now() + 1000 },
    expect: { documentId: DOC },
  });
  assert.ok(h.log.includes('admit https://m.example/verify?t=1 link:m.example'));
});

test('a dialog that opens during the load ends the wait', async () => {
  const load = Promise.withResolvers();
  const h = harness({ loadURL: () => load.promise });
  const pending = h.call('navigate', { pageId: 'p1', kind: 'url', url: 'example.org', expect: { documentId: DOC } });
  setTimeout(() => (h.state.pendingDialog = { type: 'alert', message: 'm', openedAt: 1 }), 10);
  const result = await pending;
  assert.equal(result.facts.pageId, 'p1');
  // The load still runs; ending it releases the navigation deadline's timer, which would hold the process open.
  load.resolve();
});

test('eval sends Runtime.evaluate guarded by expect and returns the value', async () => {
  const h = harness();
  h.ctx.replies['Runtime.evaluate'] = () => ({ result: { value: 7 } });
  const result = await h.call('eval', {
    pageId: 'p1',
    expression: '3+4',
    timeoutMs: 1000,
    expect: { documentId: DOC },
  });
  assert.equal(result.value, 7);
  const [sent] = h.sent;
  assert.equal(sent.method, 'Runtime.evaluate');
  assert.equal(sent.params.returnByValue, true);
  assert.equal(typeof sent.options.beforeDispatch, 'function');
  h.state.documentGeneration += 1;
  assert.throws(
    () => sent.options.beforeDispatch(),
    (e) => e.code === -32010
  );
});
