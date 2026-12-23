import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { BrowserGuestStateStore } from './host-state.ts';
import { createBrowserPageOwner } from './page-owner.ts';
import { createBrowserRemoteControl } from './remote-control.ts';
import { BrowserSessionRegistry } from './session-registry.ts';
import { createHandedOverPage, createUserTakesPage } from './user-takes-page.ts';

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

test('a sign-in asked for before its icon was read is told of it once, whichever page of the site it came from', () => {
  const f = handoffFixture();
  f.handedOver.capture('s', f.signIn());
  assert.deepEqual(f.last(), { id: 't1', opened: false });
  f.icons['https://login.test'] = 'data:image/png;base64,AAAA';
  const told = f.log.changed.length;
  f.handedOver.siteChanged('https://other.test');
  assert.equal(f.log.changed.length, told);
  f.handedOver.siteChanged('https://login.test');
  assert.deepEqual(f.last(), { id: 't1', opened: false, favicon: 'data:image/png;base64,AAAA' });
  f.handedOver.siteChanged('https://login.test');
  assert.equal(f.log.changed.length, told + 1, 'a later title or picture of the site says nothing new');
});

/** What only the card's own button does. */
const untouched = (f) => {
  assert.deepEqual([f.log.revealed, f.log.loads, f.log.reloads], [[], [], []]);
  assert.equal(f.sessions.liveGuest('s'), f.selected, 'the panel keeps its tab');
  assert.deepEqual(f.sessions.agentPage('s'), { guest: f.agentDriven, turn: 4, paused: true });
};

test('a sign-in in front of the user counts as opened as it is asked for, or as its tab comes to the screen', async () => {
  const f = handoffFixture();
  f.onScreen.add(f.named);
  f.handedOver.capture('s', f.signIn());
  await flush();
  assert.deepEqual(
    f.log.changed.map(([, state]) => state.opened),
    [false, true]
  );
  assert.deepEqual(f.log.retained, [f.named]);
  assert.equal(f.fenced.has(f.named), false);
  untouched(f);
  f.handedOver.end('s', 't1', false);

  f.onScreen.clear();
  f.handedOver.capture('s', f.signIn(f.named, { id: 't2' }));
  // Another tab on screen, and this one loading behind it, are not the sign-in before the user.
  f.onScreen.add(f.selected);
  f.handedOver.screenChanged();
  f.navigate(f.named, 'https://login.test/password');
  await flush();
  assert.deepEqual(f.last(), { id: 't2', opened: false });
  f.onScreen.add(f.named);
  f.handedOver.screenChanged();
  await flush();
  assert.deepEqual(f.last(), { id: 't2', opened: true, inView: true });
  untouched(f);
});

test('a sign-in only looked at says whether it is still in view, until its user acts in it or opens it', async () => {
  const f = handoffFixture();
  const see = async (on) => {
    f.onScreen[on ? 'add' : 'delete'](f.named);
    f.handedOver.screenChanged();
    await flush();
  };
  for (const take of [() => f.handedOver.personActed(f.named), () => f.handedOver.open('s', f.signIn())]) {
    f.handedOver.capture('s', f.signIn());
    await see(true);
    await see(false);
    assert.deepEqual(f.last(), { id: 't1', opened: true, inView: false });
    await see(true);
    assert.deepEqual(f.last(), { id: 't1', opened: true, inView: true });
    await take();
    await flush();
    assert.deepEqual(f.last(), { id: 't1', opened: true });
    const told = f.log.changed.length;
    await see(false);
    assert.equal(f.log.changed.length, told);
  }
  f.handedOver.capture('s', f.signIn());
  await see(true);
  f.handedOver.dispose();
  assert.deepEqual(f.last(), { id: 't1', opened: true, inView: false, tabGone: true });
});

test("a person's own input in the tab or its popup opens the sign-in; in another page, or once it ended, nothing", async () => {
  const f = handoffFixture();
  for (const used of [() => f.named, () => f.popup(f.named, 'https://idp.test/')]) {
    f.handedOver.capture('s', f.signIn());
    f.handedOver.personActed(f.selected);
    await flush();
    assert.equal(f.last().opened, false);
    const page = used();
    f.handedOver.personActed(page);
    f.handedOver.personActed(page);
    await flush();
    assert.deepEqual(f.last(), { id: 't1', opened: true });
    untouched(f);
    f.navigate(page, 'https://accounts.google.com/v3/signin/rejected');
    assert.equal(f.last().refusedProvider, 'Google', 'watched like one opened from its card');
    f.navigate(page, LOGIN);
    f.handedOver.end('s', 't1', false);
    const told = f.log.changed.length;
    f.handedOver.personActed(page);
    await flush();
    assert.equal(f.log.changed.length, told);
  }
});

test('a sign-in in view whose passkey fence cannot be lifted, or on a blank page, still waits for its card', async () => {
  const f = handoffFixture();
  f.onScreen.add(f.named);
  f.liftFence = async () => {
    throw new Error('no debugger');
  };
  f.handedOver.capture('s', f.signIn());
  await flush();
  assert.equal(f.last().opened, false);
  f.liftFence = async () => {};
  const blank = f.tab('about:blank');
  f.onScreen.add(blank);
  f.handedOver.capture('s', f.signIn(blank));
  await flush();
  assert.equal(f.last().opened, false);
  f.navigate(blank, LOGIN);
  await flush();
  assert.equal(f.last().opened, true, 'once it shows the sign-in');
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

test("a provider's refusal is told as the tab or its popup reaches it, and taken back when the page moves on", async () => {
  const refused = 'https://accounts.google.com/v3/signin/rejected?rrk=46';
  const f = handoffFixture();
  f.handedOver.capture('s', f.signIn());
  await f.handedOver.open('s', f.signIn());
  f.navigate(f.named, refused);
  assert.deepEqual(f.last(), { id: 't1', opened: true, refusedProvider: 'Google' });
  f.navigate(f.named, LOGIN);
  assert.deepEqual(f.last(), { id: 't1', opened: true });
  const idp = f.popup(f.named, 'https://accounts.google.com/v3/signin/identifier');
  assert.equal(f.last().refusedProvider, undefined);
  f.navigate(idp, refused);
  assert.equal(f.last().refusedProvider, 'Google', 'refused in the popup');
  // The refused page is shown as it is.
  assert.deepEqual(await f.handedOver.open('s', f.signIn()), {
    status: 'refused',
    tabId: f.state.pageId(f.named),
    provider: 'Google',
  });
  assert.deepEqual(f.log.loads, []);
  f.close(idp);
  assert.deepEqual(f.last(), { id: 't1', opened: true }, 'the refusal closed with its popup');
  const told = f.log.changed.length;
  f.navigate(f.named, 'https://login.test/password');
  assert.equal(f.log.changed.length, told, 'told only when the card would show something else');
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

test('a sign-in whose tab is already missing starts as gone and opens at its address', async () => {
  const f = handoffFixture();
  const takeover = f.signIn(null, { tab: 'p99' });
  assert.equal(f.handedOver.capture('s', takeover), null);
  assert.deepEqual(f.last(), { id: 't1', opened: false, tabGone: true });
  assert.equal((await f.handedOver.open('s', takeover)).status, 'shown');
  assert.equal(f.log.loads[0][1], LOGIN);
  assert.equal([f.selected, f.agentDriven, f.named].includes(f.log.loads[0][0]), false, 'no other tab stands in');
});

test('a tab that closed before the sign-in was asked for comes back under the id it was asked by', async () => {
  const f = handoffFixture();
  const id = f.state.pageId(f.named);
  const takeover = f.signIn();
  f.close(f.named);
  f.handedOver.capture('s', takeover);
  assert.equal(f.last().tabGone, true);
  assert.deepEqual(await f.handedOver.open('s', takeover), { status: 'shown', tabId: id });
  assert.equal(f.state.pageId(f.sessions.liveGuest('s')), id);
});

test("a closed tab's address opened in another tab, as a paired phone does, takes its place", async () => {
  const f = handoffFixture();
  f.handedOver.capture('s', f.signIn());
  f.close(f.named);
  const other = f.tab('about:blank');
  f.navigate(other, 'https://news.test/');
  assert.equal(f.last().tabGone, true);
  f.navigate(other, LOGIN);
  assert.deepEqual(f.last(), { id: 't1', opened: false });
  assert.equal(f.held.has(other), true);
});

test('a crashed tab is told as gone and loaded again at its address in place', async () => {
  const f = handoffFixture();
  f.handedOver.capture('s', f.signIn());
  await f.handedOver.open('s', f.signIn());
  f.navigate(f.named, 'https://login.test/password');
  f.crash(f.named);
  assert.deepEqual(f.last(), { id: 't1', opened: true, tabGone: true });
  assert.deepEqual(f.log.loads, [], 'nothing reloads it by itself');
  assert.equal((await f.handedOver.open('s', f.signIn())).status, 'shown');
  assert.deepEqual(f.log.loads, [[f.named, LOGIN]]);
  assert.deepEqual(f.last(), { id: 't1', opened: true });
});

test('two windows asking at once share one opening', async () => {
  const f = handoffFixture();
  f.handedOver.capture('s', f.signIn());
  f.close(f.named);
  const [first, second] = await Promise.all([f.handedOver.open('s', f.signIn()), f.handedOver.open('s', f.signIn())]);
  assert.deepEqual(first, second);
  assert.equal(first.status, 'shown');
  assert.equal(f.log.loads.length, 1, 'one new tab');
  assert.equal(f.log.revealed.length, 1);
});

test('a takeover that ends while its page opens is not shown', async () => {
  const f = handoffFixture();
  const gate = Promise.withResolvers();
  f.liftFence = () => gate.promise;
  f.handedOver.capture('s', f.signIn());
  const opening = f.handedOver.open('s', f.signIn());
  await flush();
  f.handedOver.end('s', 't1', false);
  gate.resolve();
  assert.equal((await opening).status, 'failed');
  assert.deepEqual(f.log.revealed, []);
});

const cookiesOf = (...domains) => ({ cookies: domains.map((domain) => ({ domain, path: '/' })), automatic: false });
const GOOGLE = cookiesOf('.google.com');
const GOOGLE_STEP = 'https://accounts.google.com/v3/signin/identifier';
const REFUSED = 'https://accounts.google.com/v3/signin/rejected';
const OAUTH = 'https://accounts.google.com/o/oauth2/auth?client_id=1';

test('a finished Chrome import takes a refused sign-in back to its address, and no other', async () => {
  const f = handoffFixture();
  f.handedOver.capture('s', f.signIn());
  await f.handedOver.open('s', f.signIn());
  // Nothing was refused: an import leaves the page alone.
  await f.handedOver.signInsImported(cookiesOf('.google.com', 'login.test'));
  const idp = f.popup(f.named, REFUSED);
  f.navigate(idp, REFUSED);
  await f.handedOver.signInsImported(cookiesOf('other.test'));
  assert.deepEqual(f.log.loads, [], 'not by cookies of another site');
  await f.handedOver.signInsImported(cookiesOf('.google.com', 'login.test'));
  assert.equal(idp.destroyed, true, 'the refused popup is closed');
  assert.deepEqual(f.log.loads, [[f.named, LOGIN]]);
  assert.deepEqual(f.last(), { id: 't1', opened: true });
  const [[from, to]] = f.log.offers;
  assert.ok(
    from.includes(f.state.pageId(idp)),
    'what a card offered for the closed popup is for the page opened again'
  );
  assert.equal(to, f.state.pageId(f.named));
});

test('a refused popup whose tab is closed: the sign-in opens again where it began, not at the step it was handed over at', async () => {
  const f = handoffFixture();
  const url = `${GOOGLE_STEP}?continue=${encodeURIComponent('https://mail.google.com/')}`;
  f.handedOver.capture('s', f.signIn(f.named, { url }));
  const idp = f.popup(f.named, REFUSED);
  f.close(f.named);
  await f.handedOver.signInsImported(GOOGLE);
  assert.equal(idp.destroyed, true);
  assert.deepEqual(
    f.log.loads.map(([, address]) => address),
    [`https://accounts.google.com/ServiceLogin?continue=${encodeURIComponent('https://mail.google.com/')}`]
  );
});

test('an empty address gives way to the next one an imported cookie is sent to', async () => {
  const f = handoffFixture();
  f.handedOver.capture('s', f.signIn(f.named, { url: '' }));
  f.navigate(f.named, REFUSED);
  f.signIns.set(f.named, { asks: true });
  f.starts.set(f.named, ['', OAUTH]);
  await f.handedOver.signInsImported(GOOGLE);
  assert.deepEqual(f.log.loads, [[f.named, OAUTH]]);
});

test('a refused popup starts again by itself over a page in use, or one no imported cookie is for', async () => {
  for (const [imported, tab] of [
    [cookiesOf('.google.com', 'login.test'), null],
    [GOOGLE, { asks: true }],
  ]) {
    const f = handoffFixture();
    f.handedOver.capture('s', f.signIn());
    const idp = f.popup(f.named, REFUSED);
    f.signIns.set(f.named, tab);
    f.signIns.set(idp, { asks: true });
    f.starts.set(idp, [OAUTH]);
    await f.handedOver.signInsImported(imported);
    assert.deepEqual(f.log.loads, [[idp, OAUTH]]);
  }
});

test('an import opens every idle login page its cookies are sent to again where the sign-in started, once', async () => {
  const f = handoffFixture();
  f.navigate(f.named, GOOGLE_STEP);
  f.navigate(f.agentDriven, GOOGLE_STEP);
  f.navigate(f.selected, 'https://login.test/other');
  for (const guest of [f.named, f.agentDriven, f.selected]) f.signIns.set(guest, { asks: true });
  f.starts.set(f.named, ['https://mail.google.com/']);
  f.starts.set(f.agentDriven, ['https://app.test/auth/google', OAUTH, GOOGLE_STEP]);
  f.handedOver.capture('s', f.signIn());
  await f.handedOver.open('s', f.signIn());
  const before = f.state.for(f.named).documentCommits;
  await f.handedOver.signInsImported(GOOGLE);
  assert.deepEqual(f.log.loads, [
    [f.agentDriven, OAUTH],
    [f.named, 'https://mail.google.com/'],
  ]);
  assert.equal(f.state.for(f.named).documentCommits, before + 1);
  assert.deepEqual(f.last(), { id: 't1', opened: true });
  // The site sends the imported sign-in back to its login page: nothing reloads it until another import.
  f.navigate(f.named, GOOGLE_STEP);
  await flush();
  assert.equal(f.log.loads.length, 2);
});

test('an import leaves a page that is busy, no login page, or whose sign-in goes on in its popup', async () => {
  const f = handoffFixture();
  for (const guest of [f.named, f.agentDriven, f.selected]) f.navigate(guest, GOOGLE_STEP);
  f.signIns.set(f.named, null);
  f.signIns.set(f.agentDriven, { asks: true });
  f.signIns.set(f.popup(f.agentDriven, 'https://accounts.google.com/v3/signin/challenge/totp'), null);
  await f.handedOver.signInsImported(GOOGLE);
  assert.deepEqual(f.log.loads, []);
});

test('a finished sign-in reloads the page only when it happened outside it', async () => {
  const f = handoffFixture();
  const run = async (between, done = true) => {
    f.log.reloads.length = 0;
    f.handedOver.capture('s', f.signIn());
    await f.handedOver.open('s', f.signIn());
    between();
    f.handedOver.end('s', 't1', done);
    await f.handedOver.settled('s');
    return f.log.reloads.length;
  };
  assert.equal(await run(() => f.navigate(f.named, 'https://app.test/home')), 0, 'signed in in the page itself');
  const inAnotherTab = () => f.navigate(f.selected, 'https://app.test/home');
  assert.equal(await run(inAnotherTab), 1);
  assert.equal(await run(inAnotherTab, false), 0, 'cancelled');
  const inPopup = (then = () => {}) => {
    const idp = f.popup(f.named, 'about:blank');
    f.navigate(idp, 'https://idp.test/');
    f.close(idp);
    then();
  };
  assert.equal(await run(() => inPopup()), 1, 'the page never heard of it');
  assert.equal(await run(() => inPopup(() => f.navigate(f.named, 'https://app.test/home'))), 0, 'the page went on');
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

test('a browser that goes lets every page go and tells their cards', () => {
  const f = handoffFixture();
  f.handedOver.capture('s', f.signIn());
  f.handedOver.dispose();
  assert.equal(f.held.size, 0);
  assert.deepEqual(f.last(), { id: 't1', opened: false, tabGone: true });
});

function pageFixture() {
  const sessions = new BrowserSessionRegistry();
  let nextId = 0;
  const create = () => {
    const handlers = {};
    const guest = {
      id: ++nextId,
      destroyed: false,
      isDestroyed: () => guest.destroyed,
      getURL: () => 'about:blank',
      isLoadingMainFrame: () => false,
      navigationHistory: { length: () => 1 },
      on: (event, handler) => (handlers[event] = handler),
      once: (event, handler) => (handlers[event] = handler),
      loadURL: async () => {},
    };
    return {
      guest,
      window: {
        isDestroyed: () => guest.destroyed,
        destroy() {
          guest.destroyed = true;
          handlers.destroyed?.();
        },
      },
    };
  };
  const owner = createBrowserPageOwner({ sessions, create, initialize() {} });
  const popup = create();
  sessions.setBackgroundPage('s', 'popup-1', {
    guest: popup.guest,
    window: popup.window,
    kind: 'popup',
    lastUsedAt: 0,
  });
  return { sessions, owner, popup: popup.guest };
}

test('taking a page retains it and claims it for its session', async () => {
  const { sessions, owner, popup } = pageFixture();
  const blank = await owner.ensure('s');
  const retained = [];
  const take = createUserTakesPage({
    sessionIdForGuest: (guest) => sessions.sessionIdForGuest(guest),
    claimPage: owner.claim,
    retain: (guest) => retained.push(guest),
  });
  take(blank);
  assert.deepEqual(retained, [blank]);
  assert.equal(owner.discardUntouchedBlank('s', popup), false);
  assert.equal(blank.destroyed, false);
});

test('a page no session owns is retained and nothing else', () => {
  const retained = [];
  const claimed = [];
  const take = createUserTakesPage({
    sessionIdForGuest: () => undefined,
    claimPage: (...args) => claimed.push(args),
    retain: (guest) => retained.push(guest),
  });
  take({ id: 9 });
  assert.equal(retained.length, 1);
  assert.deepEqual(claimed, []);
});

test("a paired client's control reaches onUserControl before anything can fail", async () => {
  const taken = [];
  const guest = { id: 1, isDestroyed: () => false, getURL: () => 'about:blank' };
  const remote = createBrowserRemoteControl({
    state: new BrowserGuestStateStore(),
    cdp: {},
    ensureGuest: async () => guest,
    currentGuest: () => guest,
    onUserControl: (page) => taken.push(page),
    assertResolvedUrlAllowed: async () => {
      throw new Error('refused');
    },
    drive: {},
    viewerChanged() {},
    publishFrame: async () => {},
  });
  await remote.remoteBrowserControl('s', { type: 'navigate', url: 'https://blocked.test/' }).catch(() => {});
  assert.deepEqual(taken, [guest], 'a navigation that is then refused still counts');
});
