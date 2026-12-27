import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { isDeletedSession, useSessionCatalog } from './app-session-catalog.ts';
import {
  flushCachedSessionCatalogWrite,
  readCachedSessionCatalog,
  writeCachedSessionCatalog,
} from './session-catalog-cache.ts';
import { markPartialCatalog } from '../shared/session-catalog.ts';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
});
after(() => dom.window.close());

test('a first page adds and updates rows but never removes the cached ones; the refresh ends with the whole list or an error, never on page one', async (t) => {
  window.localStorage.clear();
  const row = (id, title = id) => ({ id, title, preview: 'p', archived: false });
  writeCachedSessionCatalog([row('a'), row('z', 'cached later page')]);
  const answers = [
    markPartialCatalog([row('a', 'fresh'), row('b')]),
    new Error('connection lost'),
    [row('a', 'fresh'), row('b'), row('z')],
  ];
  window.mixdogDesktop = {
    listSessions: async () => {
      const next = answers.shift();
      if (next instanceof Error) throw next;
      return next;
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let catalog;
  const removed = [];
  function Harness() {
    catalog = useSessionCatalog(() => {});
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  });
  catalog.subscribeRemoved((ids) => removed.push(...ids));
  // The first page then a failed walk: the refresh fails as incomplete, the page keeps its rows and nothing was reported deleted.
  let failure;
  await act(async () => void (await catalog.refreshSessions().catch((error) => (failure = error))));
  assert.match(String(failure?.message), /incomplete/);
  assert.deepEqual(catalog.sessions.map((s) => `${s.id}:${s.title}`).sort(), ['a:fresh', 'b:b', 'z:cached later page']);
  assert.deepEqual(removed, []);
  answers.unshift(markPartialCatalog([row('a', 'fresh'), row('b')]));
  await act(async () => void (await catalog.refreshSessions()));
  assert.deepEqual(catalog.sessions.map((s) => s.id).sort(), ['a', 'b', 'z']);
  assert.deepEqual(removed, []);
});

/** A host that tells deletions, and answers a listing with `answer()`; `publishFirst` sends the whole list to subscribers
 *  before the listing returns, as the desktop roster does (remote-roster-feed.ts `list`). */
async function deletionHarness(t, { publishFirst }) {
  window.localStorage.clear();
  const listeners = new Set();
  const deletedListeners = new Set();
  let answer = () => [];
  window.mixdogDesktop = {
    subscribeSessions(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    subscribeSessionDeleted(listener) {
      deletedListeners.add(listener);
      return () => deletedListeners.delete(listener);
    },
    async listSessions() {
      const rows = answer();
      if (publishFirst) for (const listener of [...listeners]) listener(rows);
      return rows;
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  let catalog;
  function Harness() {
    catalog = useSessionCatalog(() => {});
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  });
  return {
    refresh: (rows) => {
      answer = () => rows;
      return act(async () => void (await catalog.refreshSessions()));
    },
    remove: (id) =>
      act(async () => {
        for (const listener of [...deletedListeners]) listener(id);
      }),
  };
}

const plainRow = (id) => ({ id, title: id, preview: 'p', archived: false });

test('a deletion leaves the next startup cache at once: a write still pending and one already made both lose the row', async (t) => {
  const host = await deletionHarness(t, { publishFirst: false });
  await host.refresh([plainRow('cache-a'), plainRow('cache-x'), plainRow('cache-y')]);
  await host.remove('cache-x');
  // The window closes before the pending write's debounce.
  flushCachedSessionCatalogWrite();
  assert.deepEqual(
    readCachedSessionCatalog().map((s) => s.id),
    ['cache-a', 'cache-y']
  );
  await host.remove('cache-y');
  flushCachedSessionCatalogWrite();
  assert.deepEqual(
    readCachedSessionCatalog().map((s) => s.id),
    ['cache-a']
  );
});

test('the desktop sequence (list, publish, subscription, resume): a whole list naming a deleted id again retires its mark; one omitting it keeps it', async (t) => {
  const host = await deletionHarness(t, { publishFirst: true });
  await host.remove('desk-gone');
  await host.remove('desk-reborn');
  await host.refresh([plainRow('desk-a'), plainRow('desk-reborn')]);
  assert.equal(isDeletedSession('desk-reborn'), false, 'listed again: a thread of the same id made since');
  assert.equal(isDeletedSession('desk-gone'), true, 'still not openable after a refresh that omits it');
});

test('a whole listing returned without a publication never clears the marks: a deleted id stays unopenable', async (t) => {
  const host = await deletionHarness(t, { publishFirst: false });
  await host.remove('remote-gone');
  await host.refresh([plainRow('remote-a')]);
  assert.equal(isDeletedSession('remote-gone'), true);
});
