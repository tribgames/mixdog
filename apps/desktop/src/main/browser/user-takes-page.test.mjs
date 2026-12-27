import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { BrowserGuestStateStore } from './host-state.ts';
import { BrowserSessionRegistry } from './session-registry.ts';
import { createHandedOverPage } from './user-takes-page.ts';

const LOGIN = 'https://login.test/start';
const flush = () => new Promise((resolve) => setImmediate(resolve));

/** Session 's' with three visible pages over the real registry and page
 *  records: the panel selects the first, the agent drove the second; a tab
 *  resolves by its id. Every page carries the agent's passkey fence. */
function handoffFixture() {
  const sessions = new BrowserSessionRegistry();
  const state = new BrowserGuestStateStore();
  const log = { loads: [], revealed: [], changed: [], reloads: [], lifted: [], retained: [], offers: [] };
  const fenced = new Set();
  const held = new Set();
  const made = [];
  const fixture = {
    ...{ liftFence: async () => {}, reload: async () => {}, icons: {}, onScreen: new Set() },
    /** What a page says when an import reads it; `starts`: where its sign-in began. */
    ...{ signIns: new Map(), starts: new Map() },
  };
  const page = (url) => {
    const guest = Object.assign(new EventEmitter(), {
      id: made.length + 1,
      url,
      destroyed: false,
      isDestroyed: () => guest.destroyed,
      isLoadingMainFrame: () => false,
      getURL: () => guest.url,
      invalidate() {},
    });
    made.push(guest);
    state.for(guest);
    fenced.add(guest);
    return guest;
  };
  const tab = (url = 'https://app.test/') => {
    const guest = page(url);
    sessions.registerVisibleGuest(guest);
    sessions.bindVisibleGuest('s', guest.id, false);
    return guest;
  };
  /** The page shows a new document, as Electron and the page record report it. */
  const navigate = (guest, url) => {
    guest.url = url;
    state.commitDocument(guest);
    guest.emit('did-navigate', {}, url);
  };
  const popup = (opener, url) => {
    const guest = page(url);
    const window = { isDestroyed: () => guest.destroyed };
    sessions.setBackgroundPage('s', `popup-${guest.id}`, { guest, window, kind: 'popup', lastUsedAt: 0, opener });
    state.changed(opener, 'popup');
    return guest;
  };
  const close = (guest) => {
    guest.destroyed = true;
    sessions.unregisterVisibleGuest(guest);
    guest.emit('destroyed');
  };
  const crash = (guest) => state.markCrashed(guest, 'renderer crashed');
  const [selected, agentDriven, named] = [tab(), tab(), tab()];
  sessions.setAgentPage('s', agentDriven, 4);
  sessions.bindVisibleGuest('s', selected.id, true);
  sessions.pauseAgentFollow('s');
  const pagesOf = (sessionId) => [
    ...sessions.visibleGuests(sessionId),
    ...[...sessions.backgroundPages(sessionId).values()].map((entry) => entry.guest),
  ];
  const handedOver = createHandedOverPage({
    resolveTab: (sessionId, id) => {
      const guest = pagesOf(sessionId).find((entry) => state.pageId(entry) === id);
      if (!guest) throw new Error(`no page "${id}"`);
      return guest;
    },
    agentPage: (sessionId) => sessions.agentPage(sessionId),
    liveGuest: (sessionId) => sessions.liveGuest(sessionId),
    sessionOf: (guest) => sessions.sessionIdForGuest(guest),
    selectGuest: (sessionId, guest) => sessions.selectGuest(sessionId, guest),
    setAgentPage: (sessionId, guest, turn) => sessions.setAgentPage(sessionId, guest, turn),
    resumeAgentFollow: (sessionId) => sessions.resumeAgentFollow(sessionId),
    pageId: (guest) => state.pageId(guest),
    popupsOf: (sessionId, guest) =>
      [...sessions.backgroundPages(sessionId).values()]
        .filter((entry) => entry.opener === guest && !entry.guest.isDestroyed())
        .map((entry) => entry.guest),
    commits: (guest) => state.for(guest).documentCommits,
    crashed: (guest) => state.for(guest).crashed,
    hold: (guest) => {
      held.add(guest);
      return () => held.delete(guest);
    },
    fence: {
      up: (guest) => fenced.has(guest),
      lift: async (guest) => {
        await fixture.liftFence(guest);
        fenced.delete(guest);
        log.lifted.push(guest);
      },
      raise: (guest) => fenced.add(guest),
    },
    onScreen: (guest) => fixture.onScreen.has(guest),
    retain: (guest) => log.retained.push(guest),
    favicon: (url) => fixture.icons[URL.parse(url)?.origin],
    address: (url) => url,
    reopen: async (_sessionId, pageId) => {
      const guest = page('about:blank');
      if (pageId) state.adoptPage(guest, pageId);
      sessions.registerVisibleGuest(guest);
      sessions.bindVisibleGuest('s', guest.id, false);
      return guest;
    },
    load: (guest, url) => {
      log.loads.push([guest, url]);
      state.takeCrashed(guest);
      navigate(guest, url || guest.url);
      guest.emit('did-finish-load');
    },
    offersFollow: (pageIds, guest) => log.offers.push([pageIds, state.pageId(guest)]),
    close,
    reveal: (sessionId, guest) => log.revealed.push([sessionId, guest]),
    reload: async (guest) => {
      log.reloads.push(guest);
      await fixture.reload();
    },
    pages: () => made.filter((guest) => !guest.destroyed),
    signInPage: async (guest) => {
      const page = fixture.signIns.get(guest);
      return page === null ? null : { asks: false, idle: () => true, ...page };
    },
    signInStarts: (guest) => fixture.starts.get(guest) ?? [guest.url],
    agentWaits: () => false,
    changed: (sessionId, takeover) => log.changed.push([sessionId, takeover]),
  });
  state.onChange((guest, event) => {
    if (event.kind === 'changed') handedOver.pageChanged(guest, event.reason);
  });
  const signIn = (guest = named, extra = {}) => ({
    id: 't1',
    tab: guest ? state.pageId(guest) : '',
    url: LOGIN,
    login: true,
    ...extra,
  });
  return Object.assign(fixture, {
    ...{ sessions, state, log, fenced, held, handedOver, signIn },
    ...{ tab, popup, navigate, close, crash, selected, agentDriven, named },
    last: () => log.changed.at(-1)?.[1],
  });
}

test('the page is fixed as the takeover starts and shown on request, not the selected tab', async () => {
  const f = handoffFixture();
  assert.equal(f.sessions.liveGuest('s'), f.selected, 'the panel has another tab selected');
  // No tab named: the page the agent last drove.
  assert.equal(f.handedOver.capture('s', f.signIn(null, { login: false })), f.agentDriven);
  assert.equal(f.handedOver.capture('s', f.signIn()), f.named);
  assert.deepEqual(f.last(), { id: 't1', opened: false });
  // An earlier tab closes meanwhile: tab moves never retarget it.
  f.close(f.selected);
  assert.deepEqual(await f.handedOver.open('s', f.signIn()), { status: 'shown', tabId: f.state.pageId(f.named) });
  assert.deepEqual(f.log.revealed, [['s', f.named]]);
  assert.equal(f.sessions.liveGuest('s'), f.named, 'the panel shows the handed-over page');
  assert.deepEqual(f.sessions.agentPage('s'), { guest: f.named, turn: 4, paused: false }, 'following panes show it');
  assert.deepEqual(f.last(), { id: 't1', opened: true });
  assert.deepEqual(f.log.loads, [], 'a page that is alive is never reloaded or navigated');
});

test('asking again never reloads a live page, wherever its sign-in has got to', async () => {
  const f = handoffFixture();
  f.handedOver.capture('s', f.signIn());
  await f.handedOver.open('s', f.signIn());
  f.navigate(f.named, 'https://login.test/one-time-code');
  assert.equal((await f.handedOver.open('s', f.signIn())).status, 'shown');
  assert.deepEqual(f.log.loads, []);
  assert.equal(f.named.url, 'https://login.test/one-time-code');
});

test('the tab and its popups, there already or opened later, are kept until the hand-over ends', async () => {
  const f = handoffFixture();
  const before = f.popup(f.named, 'https://idp.test/');
  f.handedOver.capture('s', f.signIn());
  const after = f.popup(f.named, 'https://idp.test/');
  const nested = f.popup(after, 'https://idp.test/consent');
  assert.deepEqual([...f.held], [f.named, before, after, nested], 'held from the start, shown or not');
  // A popup of another page is no part of it.
  f.popup(f.selected, 'https://news.test/');
  assert.equal(f.held.size, 4);
  f.close(nested);
  assert.equal(f.held.has(nested), false);
  f.handedOver.end('s', 'another', true);
  assert.equal(f.held.size, 3, 'another takeover ending changes nothing');
  f.handedOver.end('s', 't1', false);
  assert.equal(f.held.size, 0);
  assert.equal(f.named.listenerCount('did-navigate') + f.named.listenerCount('destroyed'), 0);
  assert.equal(f.handedOver.tracked(), 0);
});

test("the agent's passkey fence is down on every page before the hand-over is reported shown, and up again after", async () => {
  const f = handoffFixture();
  const before = f.popup(f.named, 'https://idp.test/');
  const gate = Promise.withResolvers();
  f.liftFence = () => gate.promise;
  f.handedOver.capture('s', f.signIn());
  let shown = false;
  const opening = f.handedOver.open('s', f.signIn()).then((result) => {
    shown = true;
    return result;
  });
  await flush();
  assert.equal(shown, false, 'not shown while Chromium has not acknowledged it');
  assert.equal(f.last().opened, false);
  gate.resolve();
  assert.equal((await opening).status, 'shown');
  assert.equal(f.fenced.has(f.named) || f.fenced.has(before), false);
  f.liftFence = async () => {};
  const later = f.popup(f.named, 'https://idp.test/passkey');
  await flush();
  assert.equal(f.fenced.has(later), false, 'a popup opened during the hand-over too');
  f.handedOver.end('s', 't1', true);
  for (const guest of [f.named, before, later]) assert.equal(f.fenced.has(guest), true);
});

test('a page whose passkey fence cannot be lifted is not reported as one to sign in on', async () => {
  const f = handoffFixture();
  f.liftFence = async () => {
    throw new Error('no debugger');
  };
  f.handedOver.capture('s', f.signIn());
  assert.deepEqual(await f.handedOver.open('s', f.signIn()), { status: 'failed', message: 'no debugger' });
  assert.equal(f.last().opened, false);
  // Any other step does not need a passkey.
  const step = f.signIn(f.named, { id: 't2', login: false });
  f.handedOver.capture('s', step);
  assert.equal((await f.handedOver.open('s', step)).status, 'shown');
});

test('a tab the user closed is told as gone and opens again at its address under the same id', async () => {
  const f = handoffFixture();
  const id = f.state.pageId(f.named);
  f.handedOver.capture('s', f.signIn());
  await f.handedOver.open('s', f.signIn());
  f.close(f.named);
  assert.deepEqual(f.last(), { id: 't1', opened: true, tabGone: true });
  assert.equal(f.handedOver.tracked(), 1, 'closing the tab is not a cancel');
  const result = await f.handedOver.open('s', f.signIn());
  assert.deepEqual(result, { status: 'shown', tabId: id });
  const guest = f.sessions.liveGuest('s');
  assert.deepEqual(f.log.loads, [[guest, LOGIN]]);
  assert.notEqual(guest, f.named);
  assert.deepEqual(f.last(), { id: 't1', opened: true });
  assert.equal(f.held.has(guest), true, 'kept like the first one');
  assert.equal(f.fenced.has(guest), false);
});

const cookiesOf = (...domains) => ({ cookies: domains.map((domain) => ({ domain, path: '/' })), automatic: false });
const GOOGLE = cookiesOf('.google.com');
const GOOGLE_STEP = 'https://accounts.google.com/v3/signin/identifier';

test('an import leaves a page that is busy, no login page, or whose sign-in goes on in its popup', async () => {
  const f = handoffFixture();
  for (const guest of [f.named, f.agentDriven, f.selected]) f.navigate(guest, GOOGLE_STEP);
  f.signIns.set(f.named, null);
  f.signIns.set(f.agentDriven, { asks: true });
  f.signIns.set(f.popup(f.agentDriven, 'https://accounts.google.com/v3/signin/challenge/totp'), null);
  await f.handedOver.signInsImported(GOOGLE);
  assert.deepEqual(f.log.loads, []);
});

test('the agent waits for the reload that follows a sign-in', async () => {
  const f = handoffFixture();
  const loaded = Promise.withResolvers();
  f.reload = () => loaded.promise;
  f.handedOver.capture('s', f.signIn());
  f.navigate(f.selected, 'https://app.test/home');
  f.handedOver.end('s', 't1', true);
  let settled = false;
  const waiting = f.handedOver.settled('s').then(() => {
    settled = true;
  });
  await flush();
  assert.equal(settled, false);
  loaded.resolve();
  await waiting;
});

test('a named tab that cannot be resolved fails any other step instead of handing over another page', () => {
  const f = handoffFixture();
  f.handedOver.capture('s', f.signIn());
  const missing = f.signIn(null, { id: 't2', tab: 'p99', login: false });
  assert.throws(() => f.handedOver.capture('s', missing), /Cannot hand over tab "p99": no page "p99"/);
  assert.equal(f.handedOver.tracked(), 0, 'nothing is recorded for the failed hand-over');
  assert.equal(f.held.size, 0);
});
