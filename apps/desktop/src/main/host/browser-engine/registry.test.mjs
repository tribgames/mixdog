import assert from 'node:assert/strict';
import { test } from 'node:test';

import { HostRpcError } from '../connection.ts';
import { createLeases } from './lease.ts';
import { registerEngineMethod } from './registry.ts';

const SECRET = 'hunter2hunter2hunter2';

function harness({ destroyed = false, transcript } = {}) {
  const log = [];
  const handlers = new Map();
  const puts = [];
  const connection = {
    request: async (method, params) => {
      log.push(`request ${method}`);
      puts.push(params);
      return {};
    },
    handleRequest: (method, handler) => handlers.set(method, handler),
  };
  const guest = { getURL: () => 'https://a.example/', isDestroyed: () => destroyed };
  const state = { pageId: 'p1', documentGeneration: 1, cdpSessions: new Map() };
  let seq = 0;
  const ctx = {
    page: (pageId) => (pageId === 'p1' ? { guest, state } : undefined),
    session: () => undefined,
    cdp: {},
    events: {
      flush: (pageId) => log.push(`flush ${pageId}`),
      facts: (pageId) => ({ pageId, seq: ++seq, url: `https://a.example/?k=${SECRET}` }),
    },
    redactKnown: (_pageId, text) => text.replaceAll(SECRET, '[SECRET]'),
    isEngineMode: () => true,
    transcript,
  };
  const call = (method, params) => handlers.get(method)(params, new AbortController().signal);
  return { log, connection, ctx, puts, call };
}

test('a stale expect is -32010 with the facts, before the handler runs', async () => {
  let ran = false;
  const h = harness();
  registerEngineMethod(h.connection, h.ctx, 'host/browser/x', async () => {
    ran = true;
    return {};
  });
  await assert.rejects(
    h.call('host/browser/x', { pageId: 'p1', expect: { documentId: 'p1:0' } }),
    (e) => e.code === -32010 && e.data.reason === 'document' && e.data.facts.pageId === 'p1'
  );
  assert.equal(ran, false);
  assert.deepEqual(h.log, ['flush p1']);
  const fresh = await h.call('host/browser/x', { pageId: 'p1', expect: { documentId: 'p1:1' } });
  assert.deepEqual(Object.keys(fresh), ['facts']);
});

test('the handler guards its own send against a page that moved after the first check', async () => {
  const h = harness();
  registerEngineMethod(h.connection, h.ctx, 'host/browser/x', async (params, _signal, page) => {
    page.state.documentGeneration += 1;
    return page.guarded(params.expect, async () => 'sent');
  });
  await assert.rejects(
    h.call('host/browser/x', { pageId: 'p1', expect: { documentId: 'p1:1' } }),
    (e) => e.code === -32010
  );
});

test('every string of a result and of an error is masked with what the page knows', async () => {
  const h = harness();
  registerEngineMethod(h.connection, h.ctx, 'host/browser/ok', async () => ({
    text: `a ${SECRET} b`,
    list: [SECRET, 4],
    nested: { deep: `x ${SECRET}` },
  }));
  registerEngineMethod(h.connection, h.ctx, 'host/browser/bad', async () => {
    throw new HostRpcError(-32015, `refused ${SECRET}`, { reason: SECRET });
  });
  const result = await h.call('host/browser/ok', { pageId: 'p1' });
  assert.equal(JSON.stringify(result).includes(SECRET), false);
  assert.equal(result.text, 'a [SECRET] b');
  assert.equal(result.facts.url, 'https://a.example/?k=[SECRET]');
  await assert.rejects(h.call('host/browser/bad', { pageId: 'p1' }), (e) => {
    assert.equal(e.code, -32015);
    assert.equal(JSON.stringify([e.message, e.data]).includes(SECRET), false);
    return true;
  });
});

test('a handler runs under the page lease: the person taking the page aborts it with -32012, and a held page refuses the next', async () => {
  const h = harness();
  const leases = createLeases(
    { notify: () => undefined, handleNotification: () => undefined, onClose: () => undefined },
    h.ctx
  );
  h.ctx.leases = leases;
  let seen;
  let runs = 0;
  registerEngineMethod(h.connection, h.ctx, 'host/browser/x', (_params, signal) => {
    seen = signal;
    runs += 1;
    return new Promise((_resolve, reject) => signal.addEventListener('abort', () => reject(signal.reason)));
  });
  const running = h.call('host/browser/x', { pageId: 'p1' });
  await new Promise((resolve) => setImmediate(resolve));
  leases.onUserInput('p1', 'pointer');
  await assert.rejects(running, (e) => e.code === -32012);
  assert.equal(seen.aborted, true);
  // The person still holds the page: the next step of a command that already has it is refused before its handler
  // starts, and never resumes once they let go.
  await assert.rejects(h.call('host/browser/x', { pageId: 'p1' }), (e) => e.code === -32012);
  assert.equal(runs, 1);
});
