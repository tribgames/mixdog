import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { createBrowserDisplayTracking } from './display-tracking.ts';
import { createBrowserPartViews, browserPartHost, browserPartViewer } from './part-views.ts';
import { BrowserSessionRegistry } from './session-registry.ts';
import { createBrowserSessionTabStrip } from './session-tab-strip.ts';
import { createBrowserTabs } from './tabs.ts';

const S = 'session';
const part = (...tabIds) => ({ kind: 'browser', sessionId: S, ...(tabIds.length ? { tabIds } : {}) });

function fixture(pages = ['one', 'two', 'three'], over = undefined) {
  const sessions = new BrowserSessionRegistry();
  const log = [];
  let ids = 0;
  const makeGuest = (title) => {
    let destroyed = false;
    let painting = false;
    return Object.assign(new EventEmitter(), {
      id: ++ids,
      title,
      isDestroyed: () => destroyed,
      isCrashed: () => false,
      isOffscreen: () => true,
      setBackgroundThrottling() {},
      isLoading: () => false,
      isAudioMuted: () => false,
      isCurrentlyAudible: () => false,
      setAudioMuted() {},
      startPainting: () => {
        painting = true;
      },
      stopPainting: () => {
        painting = false;
      },
      isPainting: () => painting,
      getFrameRate: () => 60,
      setFrameRate() {},
      invalidate() {},
      getTitle: () => title,
      getURL: () => `https://example.test/${title}`,
      isLoadingMainFrame: () => false,
      navigationHistory: { length: () => 2 },
      close() {
        destroyed = true;
        this.emit('destroyed');
      },
    });
  };
  const addPage = (name, kind, opener, session = S) => {
    const guest = makeGuest(name);
    const page = { guest, kind, opener, lastUsedAt: 0, window: { isDestroyed: () => guest.isDestroyed() } };
    sessions.setBackgroundPage(session, name, page);
    guest.once('destroyed', () => sessions.deleteBackgroundPage(session, name, page));
    views.watch(guest);
    display.track(guest);
    return page;
  };
  const pageId = (guest) => `p${guest.id}`;
  const views = createBrowserPartViews({
    sessions,
    pageId,
    mainWindow: 'main',
    emptied: (sessionId, window) => log.push(['emptied', sessionId, window]),
    raise: (window) => log.push(['raise', window]),
    over,
  });
  const display = createBrowserDisplayTracking(sessions);
  const guests = pages.map((name) => addPage(name, 'user').guest);
  sessions.selectGuest(S, guests[0]);
  const tabs = createBrowserTabs({
    visibleGuests: (owner) => sessions.visibleGuests(owner),
    backgroundPages: (owner) => sessions.backgroundPages(owner),
    ensureOffscreen: (_owner, name) => addPage(name, 'agent'),
    pageId,
    currentGuest: (owner) => sessions.currentGuest(owner),
    selectGuest: (owner, guest) => sessions.selectGuest(owner, guest),
    closeGuest: (guest) => guest.close(),
  });
  const strip = views.strip(
    createBrowserSessionTabStrip({
      tabs,
      currentGuest: (owner) => sessions.currentGuest(owner),
      lifecycle: { restoreSession: async () => {}, claimPage() {}, replacementPage: () => null },
      pageId,
      retainGuest() {},
    })
  );
  const seen = (viewer) => strip.list(viewer).map((tab) => (tab.active ? `[${tab.title}]` : tab.title));
  const popup = (opener, name, selected = true) => {
    const { guest } = addPage(name, 'popup', opener);
    views.join(opener, guest);
    if (selected) sessions.selectGuest(S, guest);
    return guest;
  };
  return { sessions, views, strip, guests, seen, popup, addPage, log, display, pageId };
}

test('a tab taken out leaves the panel for its window and comes back in its old place, each window with its own page', () => {
  const { views, strip, guests, seen } = fixture();
  assert.deepEqual(seen(S), ['[one]', 'two', 'three']);
  views.open(part('p2'), 'apart');
  const apart = browserPartViewer(part('p2'));
  assert.deepEqual(seen(S), ['[one]', 'three']);
  assert.deepEqual(seen(apart), ['[two]']);

  // What is picked in one window changes no other.
  strip.select(S, 'p3');
  strip.select(apart, 'p2');
  assert.deepEqual(seen(S), ['one', '[three]']);
  assert.equal(views.currentGuest(apart), guests[1]);
  assert.equal(views.windowOfGuest(guests[1]), 'apart');
  assert.equal(views.windowOfGuest(guests[0]), 'main');

  views.close(part('p2'));
  assert.deepEqual(seen(S), ['one', '[two]', 'three']);
  assert.throws(() => views.sessionOf(apart), /has closed/);
  assert.equal(views.currentGuest(apart), null);
});

test('a separate window reaches its own session alone, a takeover’s bound fill by the session', async () => {
  const calls = [];
  const record =
    (name) =>
    (...args) =>
      calls.push([name, ...args]);
  const host = browserPartHost(
    {
      browserPageMetadata: record('metadata'),
      browserCredentialFill: record('fill'),
      browserHistorySearch: record('history'),
    },
    () => part('p2', 'p3')
  );
  await host.browserPageMetadata(S);
  await host.browserCredentialFill(S, 'login');
  await host.browserCredentialFill(S, 'login', 'secret_12345678');
  await host.browserHistorySearch('x');
  assert.deepEqual(calls, [
    ['metadata', 'session--part-p2'],
    ['fill', 'session--part-p2', 'login', undefined],
    ['fill', S, 'login', 'secret_12345678'],
    ['history', 'x'],
  ]);
  await assert.rejects(async () => host.browserPageMetadata('another'), /another session/);
  assert.throws(() => browserPartViewer(part('../x')), /invalid/);
});
