import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { createBrowserHostDisplayMethods } from './host-methods.ts';
import { createBrowserSurfaceRequests } from './guest-surface-requests.ts';
import { createBrowserDisplayTracking } from './display-tracking.ts';
import {
  createBrowserPartViews,
  browserPartHost,
  browserPartViewer,
  followBrowserParts,
  separateBrowserHost,
} from './part-views.ts';
import { BrowserSessionRegistry } from './session-registry.ts';
import { createBrowserSessionTabStrip } from './session-tab-strip.ts';
import { controlSessionTab } from './tabs-close-result.ts';
import { createBrowserTabs } from './tabs.ts';
import { agentHomeSessionId } from '../../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import {
  roomMemberSessionId,
  roomSessionId,
} from '../../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import { conversationsOver } from '../../shared/surface-owner.ts';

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

test('new tabs and pop-ups of a part belong to it, and the last one closed says so; the others are the panel’s', async () => {
  const { views, strip, guests, seen, popup, log } = fixture();
  views.open(part('p2'), 'apart');
  const apart = browserPartViewer(part('p2'));
  const opened = popup(guests[1], 'signin');
  strip.create(apart);
  popup(guests[0], 'other', false);
  assert.deepEqual(seen(apart), ['two', 'signin', '[user-tab-1]']);
  assert.deepEqual(seen(S), ['[one]', 'three', 'other']);
  // Its own strip hides p2 by the part's name: what was opened there is not its to know.
  assert.deepEqual(
    strip.shown(S).map(({ title }) => title),
    ['one', 'two', 'three', 'other']
  );

  assert.deepEqual(await controlSessionTab(strip, apart, { type: 'close-tab', tabId: `p${opened.id}` }), {
    remainingTabs: 2,
  });
  await controlSessionTab(strip, apart, { type: 'close-tab', tabId: 'p2' });
  assert.deepEqual(log, []);
  const [last] = strip.list(apart);
  assert.deepEqual(await controlSessionTab(strip, apart, { type: 'close-tab', tabId: last.id }), { remainingTabs: 0 });
  assert.deepEqual(log, [['emptied', S, 'apart']]);
  assert.equal(views.emptied(apart), true);
  assert.equal(views.emptied(S), false);
  assert.deepEqual(seen(S), ['[one]', 'three', 'other']);
});

test('the whole panel takes every page, with those the agent opens later; the panel makes none for want of them', () => {
  const { views, sessions, seen, addPage, guests } = fixture(['one']);
  views.open(part(), 'apart');
  const apart = browserPartViewer(part());
  const { guest } = addPage('agent', 'agent');
  sessions.selectGuest(S, guest);
  sessions.setAgentPage(S, guest, 1);
  assert.deepEqual(seen(apart), ['one', '[agent]']);
  assert.equal(views.currentGuest(S), guest, 'shown there until the panel has folded');
  assert.equal(views.has(S, guest), false);
  assert.equal(views.agentPage(apart).guest, guest);
  assert.equal(views.agentPage(S), null, 'the panel does not follow it');
  views.close(part());
  assert.equal(views.currentGuest(S), guest);
  assert.equal(views.has(S, guests[0]), true);
});

test('the rest of the panel taken out shows the page the panel showed', () => {
  const { views, strip, seen } = fixture();
  strip.select(S, 'p3');
  views.open(part('p2'), 'apart');
  strip.select(browserPartViewer(part('p2')), 'p2');
  assert.deepEqual(seen(S), ['one', '[three]']);
  views.open(part(), 'rest');
  assert.deepEqual(seen(browserPartViewer(part())), ['one', '[three]']);
});

test('a carry given up before its window read anything changes no selection', () => {
  const { views, seen } = fixture();
  views.open(part('p2'), 'apart');
  views.close(part('p2'));
  assert.deepEqual(seen(S), ['[one]', 'two', 'three']);
});

test('a page runs and paints for as long as one window shows it', () => {
  const { sessions, views, guests, display } = fixture();
  const released = [];
  const methods = createBrowserHostDisplayMethods({
    sessions,
    views,
    display,
    displayTextures: { setPanelActive() {} },
    presentationReads: { release() {} },
    pageSurface: { releasePixels: (viewer) => released.push(viewer) },
    nativeViews: null,
    fullscreen: null,
  });
  views.onMoved((_session, _guests, ended) => ended && methods.partClosed(ended));
  const [, page] = guests;
  sessions.selectGuest(S, page);
  methods.setGuestActive(S, page.id, true);
  views.open(part('p2'), 'apart');
  const apart = browserPartViewer(part('p2'));
  methods.setGuestActive(apart, page.id, true);
  // The panel lets go after the other window has the page, as in every move.
  methods.setGuestActive(S, page.id, false);
  assert.equal(page.isPainting(), true);
  assert.deepEqual(released, []);
  // The way back: the closing window's own report comes late, or never.
  methods.setGuestActive(S, page.id, true);
  views.close(part('p2'));
  assert.equal(page.isPainting(), true);
  methods.setGuestActive(apart, page.id, false);
  assert.equal(page.isPainting(), true);
  methods.setGuestActive(S, page.id, false);
  assert.equal(page.isPainting(), false);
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

test('the window of a browser or of a conversation is given its own view of the host', async () => {
  const calls = [];
  const host = {
    browserPageMetadata: async (sessionId) => calls.push(sessionId),
    releaseSession: (sessionId) => calls.push(`release ${sessionId}`),
  };
  for (const given of [part('p2'), { kind: 'conversation', sessionId: S }]) {
    const own = separateBrowserHost(host, given);
    await own.browserPageMetadata(S);
    await assert.rejects(async () => own.browserPageMetadata('another'), /another session/);
    assert.throws(() => own.releaseSession('another'), /another session/);
  }
  assert.deepEqual(calls, ['session--part-p2', 'session--part-conversation']);
  assert.equal(separateBrowserHost(host, { kind: 'settings' }), host);
  let shown = { kind: 'conversation', sessionId: S };
  const own = separateBrowserHost(host, shown, () => shown);
  shown = { kind: 'conversation', sessionId: 'next' };
  await own.browserPageMetadata('next');
  assert.equal(calls.at(-1), 'next--part-conversation', 'the window went on with another conversation');
  await assert.rejects(async () => own.browserPageMetadata(S), /another session/);
});

test('the host follows the windows that are open already, and those that come and go', () => {
  const { views, seen } = fixture();
  let tell;
  const there = part('p3');
  const stop = followBrowserParts(
    views,
    {
      list: () => [{ part: { kind: 'settings' } }, { part: there }],
      holder: (matches) => (matches(there) ? 7 : null),
      watch: (watcher) => {
        tell = watcher;
        return () => {
          tell = null;
        };
      },
    },
    (contentsId) => `window ${contentsId}`
  );
  assert.equal(views.windowOf(browserPartViewer(there)), 'window 7');
  tell({ type: 'opened', part: part('p2'), contentsId: 8 });
  tell({ type: 'opened', part: { kind: 'terminal', sessionId: S }, contentsId: 9 });
  assert.deepEqual(seen(S), ['[one]']);
  tell({ type: 'resized', part: part('p2'), contentsId: 8 });
  tell({ type: 'closed', part: there, contentsId: 7 });
  tell({ type: 'closed', part: part('p2'), contentsId: 8 });
  assert.deepEqual(seen(S), ['[one]', 'two', 'three']);
  stop();
  assert.equal(tell, null);
});

test('the panel goes with its conversation, and what stands apart from it comes back to it there', () => {
  const { views, strip, sessions, guests, seen, addPage, log } = fixture();
  const conversation = { kind: 'conversation', sessionId: S };
  const beside = browserPartViewer(conversation);
  views.open(part('p2'), 'apart');
  const apart = browserPartViewer(part('p2'));
  strip.select(apart, 'p2');
  strip.select(S, 'p3');
  views.open(conversation, 'conversation');
  assert.deepEqual(seen(beside), ['one', '[three]'], 'as the panel stood');
  assert.deepEqual(seen(apart), ['[two]']);
  assert.equal(views.windowOfGuest(guests[0]), 'conversation');
  assert.equal(views.windowOfGuest(guests[1]), 'apart');

  // The agent opens a page: it is where the conversation is.
  const sent = [];
  const shell = (name) => ({
    isDestroyed: () => false,
    webContents: { isDestroyed: () => false, send: (_channel, request) => sent.push([name, request]) },
  });
  const windows = { apart: shell('apart'), conversation: shell('conversation') };
  const { requestBrowserSurface } = createBrowserSurfaceRequests({
    window: shell('main'),
    sessions,
    state: {},
    apart: views.apart,
    home: (id) => views.home(id) && { ...views.home(id), window: windows[views.home(id).window] },
    wholeWindow: (id) => windows[views.wholeWindow(id)] ?? null,
  });
  const { guest } = addPage('agent', 'agent');
  sessions.selectGuest(S, guest);
  assert.equal(views.windowOfGuest(guest), 'conversation');
  requestBrowserSurface(S, true, { tabId: `p${guest.id}` });
  requestBrowserSurface(S, 'handoff', { tabId: `p${guest.id}` });
  assert.deepEqual(
    sent.map(([name, { reveal }]) => [name, reveal]),
    [
      ['conversation', true],
      ['conversation', true],
    ]
  );
  assert.deepEqual(log, [['raise', 'conversation']]);

  views.close(part('p2'));
  assert.deepEqual(
    seen(beside),
    ['one', '[two]', 'three', 'agent'],
    'back beside the conversation, not in the main one'
  );
  views.close(conversation);
  assert.deepEqual(seen(S), ['one', '[two]', 'three', 'agent']);
  assert.equal(views.windowOfGuest(guests[1]), 'main');
  assert.throws(() => views.sessionOf(beside), /has closed/);
});

test('a conversation that comes back first changes nothing in the browser window that stays', () => {
  const { views, strip, seen } = fixture();
  const conversation = { kind: 'conversation', sessionId: S };
  views.open(conversation, 'conversation');
  views.open(part('p2'), 'apart');
  const apart = browserPartViewer(part('p2'));
  strip.select(browserPartViewer(conversation), 'p3');
  strip.select(apart, 'p2');
  views.close(conversation);
  assert.deepEqual(seen(S), ['one', '[three]']);
  assert.deepEqual(seen(apart), ['[two]']);
});

test('what the agent shows while the window of the conversation loads reaches it once it is up, or the main one', () => {
  for (const end of ['live', 'closed']) {
    const { views, sessions, log } = fixture();
    let change;
    const sent = [];
    const shell = (name) => ({
      isDestroyed: () => false,
      webContents: { isDestroyed: () => false, send: (_channel, { handoff }) => sent.push([name, handoff === true]) },
    });
    const own = shell('conversation');
    followBrowserParts(
      views,
      {
        list: () => [],
        holder: () => null,
        watch: (watcher) => {
          change = watcher;
          return () => {};
        },
      },
      () => own
    );
    const { requestBrowserSurface } = createBrowserSurfaceRequests({
      window: shell('main'),
      sessions,
      state: {},
      apart: views.apart,
      home: views.home,
    });
    const conversation = { kind: 'conversation', sessionId: S };
    change({ type: 'opened', part: conversation, contentsId: 7 });
    requestBrowserSurface(S, true, { tabId: 'p1' });
    requestBrowserSurface(S, 'handoff', { tabId: 'p1' });
    assert.deepEqual(sent, [], 'nobody would hear it');
    assert.deepEqual(log, [['raise', own]]);
    change({ type: end, part: conversation, contentsId: 7 });
    const to = end === 'live' ? 'conversation' : 'main';
    assert.deepEqual(sent.splice(0), [
      [to, false],
      [to, true],
    ]);
    requestBrowserSurface(S, true, { tabId: 'p1' });
    assert.deepEqual(sent, [[to, false]], 'at once from then on');
  }
});
test('a hidden browser is told to the window that shows the whole panel too', () => {
  const { views, sessions } = fixture();
  views.open(part(), 'apart');
  const sent = [];
  const shell = (name) => ({
    isDestroyed: () => false,
    webContents: { isDestroyed: () => false, send: (_channel, { hide }) => sent.push([name, hide]) },
  });
  createBrowserSurfaceRequests({
    window: shell('main'),
    sessions,
    state: {},
    wholeWindow: (id) => views.wholeWindow(id) && shell(views.wholeWindow(id)),
  }).requestBrowserSurface(S, 'hide');
  assert.deepEqual(sent, [
    ['main', true],
    ['apart', true],
  ]);
});

test('a page shown to the user opens no panel for a tab that stands apart; a hand-over brings its window forward', () => {
  const { views, sessions, log, guests } = fixture();
  views.open(part('p2'), 'apart');
  const sent = [];
  const { requestBrowserSurface } = createBrowserSurfaceRequests({
    window: {
      isDestroyed: () => false,
      webContents: { isDestroyed: () => false, send: (_channel, r) => sent.push(r) },
    },
    sessions,
    state: {},
    apart: views.apart,
  });
  requestBrowserSurface(S, true, { tabId: 'p2' });
  requestBrowserSurface(S, true, { tabId: 'p1' });
  requestBrowserSurface(S, 'handoff', { tabId: 'p2' });
  assert.deepEqual(sent, [
    { sessionId: S, reveal: false },
    { sessionId: S, reveal: true, tabId: 'p1' },
    { sessionId: S, reveal: false },
  ]);
  assert.deepEqual(log, [['raise', 'apart']]);
  sessions.selectGuest(S, guests[1]);
  assert.equal(views.apart(S).whole, false, 'a request that names no page is about the selected one');
});

test("a conversation's sub-agents have their browser in its window, until the main window opens it or that window goes", async () => {
  const over = (sessionId) => ({ sub: [S], below: ['sub', S] })[sessionId] ?? [];
  const { views, sessions, addPage, seen } = fixture(['one'], over);
  const conversation = { kind: 'conversation', sessionId: S };
  const { guest } = addPage('found', 'agent', undefined, 'sub');
  sessions.selectGuest('sub', guest);
  assert.equal(views.home('sub'), null);
  views.open(conversation, 'conversation');
  const there = browserPartViewer({ kind: 'conversation', sessionId: 'sub' });
  assert.equal(views.home('sub').window, 'conversation');
  assert.equal(views.home('below').window, 'conversation');
  assert.equal(views.home('stranger'), null);
  assert.equal(views.windowOfGuest(guest), 'conversation');
  assert.deepEqual(seen(there), ['[found]']);

  // Its page may drive it there; another conversation's stays out of reach.
  const asked = [];
  const own = separateBrowserHost(
    { browserPageMetadata: async (viewer) => asked.push([viewer, views.sessionOf(viewer)]) },
    conversation,
    undefined,
    over
  );
  await own.browserPageMetadata('sub');
  assert.deepEqual(asked, [[there, 'sub']]);
  await assert.rejects(async () => own.browserPageMetadata('stranger'), /another session/);

  views.panelShown('sub', true);
  assert.equal(views.windowOfGuest(guest), 'main', 'opened beside its own tab in the main window');
  assert.equal(views.isGone(there), true);
  views.panelShown(there, true);
  assert.equal(views.windowOfGuest(guest), 'conversation', 'and asked for in the conversation again');

  views.close(conversation);
  assert.equal(views.windowOfGuest(guest), 'main');
  assert.equal(views.currentGuest('sub'), guest);
  assert.equal(views.home('below'), null);
});

test("a room's members and a bot's task sessions have their browser in the window of the room or the bot's chat", async () => {
  const room = roomSessionId('abc123');
  const member = roomMemberSessionId('abc123', 'watcher');
  const home = agentHomeSessionId('watcher');
  const works = (sessionId, ownerSessionId) => ({ sessionId, parentSessionId: ownerSessionId, ownerSessionId });
  const sources = {
    sessions: [
      { id: 'task', taskAgent: 'watcher', taskFrom: 'home' },
      { id: 'room-task', taskAgent: 'watcher', taskFrom: 'room' },
    ],
    pool: [works('member-sub', member), works('task-sub', 'task')],
  };
  const over = (sessionId) => conversationsOver(sessionId, sources);
  for (const [sessionId, below, stranger] of [
    [room, [member, 'member-sub'], 'task'],
    [home, ['task', 'task-sub'], 'room-task'],
  ]) {
    const { views } = fixture(['one'], over);
    const conversation = { kind: 'conversation', sessionId };
    views.open(conversation, 'conversation');
    const own = separateBrowserHost({ browserPageMetadata: async (viewer) => viewer }, conversation, undefined, over);
    for (const id of below) {
      assert.equal(views.home(id)?.window, 'conversation', id);
      assert.equal(await own.browserPageMetadata(id), browserPartViewer({ kind: 'conversation', sessionId: id }));
    }
    assert.equal(views.home(stranger), null);
    await assert.rejects(async () => own.browserPageMetadata(stranger), /another session/);
  }
});
