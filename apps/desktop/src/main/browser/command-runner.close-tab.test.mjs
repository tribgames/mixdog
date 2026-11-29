import assert from 'node:assert/strict';
import test from 'node:test';
import { createBrowserCommandRunner } from './command-runner.ts';
import { createBrowserPanelFold } from './panel-fold.ts';
import { BrowserSessionRegistry } from './session-registry.ts';
import { createBrowserTabs } from './tabs.ts';

const page = (id, url) => ({
  id,
  destroyed: false,
  isDestroyed() {
    return this.destroyed;
  },
  getURL: () => url,
  getTitle: () => '',
  isLoadingMainFrame: () => false,
});

/** A runner over a real session registry, tab surface and panel fold;
 *  `surfaces` records the panel hides (guest-lifecycle requestBrowserSurface). */
function fixture() {
  const sessions = new BrowserSessionRegistry();
  const surfaces = [];
  createBrowserPanelFold({ sessions, hide: (sessionId) => surfaces.push([sessionId, 'hide']), holdMs: 10 });
  const backgroundPage = (sessionId, name, guest) => {
    const window = {
      closed: false,
      isDestroyed() {
        return this.closed;
      },
      destroy() {
        this.closed = true;
        guest.destroyed = true;
      },
    };
    const entry = { window, guest, lastUsedAt: 0, kind: 'agent' };
    sessions.setBackgroundPage(sessionId, name, entry);
    return entry;
  };
  const tabs = createBrowserTabs({
    visibleGuests: (sessionId) => sessions.visibleGuests(sessionId),
    backgroundPages: (sessionId) => sessions.backgroundPages(sessionId),
    backgroundEntryByPageId: () => null,
    ensureOffscreen: () => assert.fail('close_tab makes no page'),
    destroyBackgroundPage: (sessionId, name, entry) => {
      entry.window.destroy();
      sessions.deleteBackgroundPage(sessionId, name, entry);
    },
    pageId: (guest) => `p${guest.id}`,
    currentGuest: (sessionId) => sessions.currentGuest(sessionId),
    selectGuest: (sessionId, guest) => sessions.selectGuest(sessionId, guest),
    closeGuest: () => assert.fail('close_tab closes no visible page'),
  });
  const run = createBrowserCommandRunner({
    state: {},
    approvals: { approve: async () => {} },
    browserSessions: sessions,
    lifecycle: { restoreSession: async () => {} },
    tabs,
    downloads: {},
    taskLifecycle: {},
    retainGuest() {},
    drivePage: () => () => {},
    assertNoTakeover() {},
    services: {},
  });
  return { sessions, surfaces, backgroundPage, run };
}

test('closing the page an earlier open showed, the last one, folds the panel instead of leaving it on a blank page', async () => {
  const f = fixture();
  // navigate background:true tab "at", then `open` (its reveal selects the page).
  const at = page(21, 'https://alternativeto.net/manage-item/');
  f.backgroundPage('s', 'at', at);
  f.sessions.selectGuest('s', at);

  const reply = await f.run({ action: 'close_tab', tab: 'at', session_id: 's' });
  assert.equal(reply.text, 'Closed background tab "at".');
  assert.equal(f.sessions.paneGuest('s'), null, 'no page is left for the panel to show');
  assert.deepEqual(f.surfaces, [['s', 'hide']]);
});

test('a close that leaves the session a page keeps the panel as it is', async () => {
  const f = fixture();
  const shown = page(1, 'https://example.test/report');
  f.sessions.registerVisibleGuest(shown);
  f.sessions.bindVisibleGuest('s', 1, true);
  f.backgroundPage('s', 'scratch', page(2, 'https://example.test/helper'));
  await f.run({ action: 'close_tab', tab: 'scratch', session_id: 's' });

  // The shown background page closes, but another of the session's pages stays.
  const other = fixture();
  const result = page(3, 'https://example.test/result');
  other.backgroundPage('s', 'result', result);
  other.backgroundPage('s', 'helper', page(4, 'https://example.test/helper'));
  other.sessions.selectGuest('s', result);
  await other.run({ action: 'close_tab', tab: 'result', session_id: 's' });

  assert.deepEqual([...f.surfaces, ...other.surfaces], []);
});

test('closing two tabs in one call leaves both gone, and all:true closes disposable background pages only', async () => {
  const f = fixture();
  const one = page(10, 'https://example.test/one');
  const two = page(11, 'https://example.test/two');
  const kept = page(12, 'https://example.test/user');
  f.backgroundPage('s', 'one', one);
  f.backgroundPage('s', 'two', two);
  const userEntry = f.backgroundPage('s', 'user-tab-1', kept);
  userEntry.kind = 'user';

  const multi = await f.run({ action: 'close_tab', tabs: ['one', 'two'], session_id: 's' });
  assert.equal(multi.text, 'Closed 2 background tabs: "one", "two".');
  assert.equal(one.isDestroyed(), true);
  assert.equal(two.isDestroyed(), true);
  assert.equal(f.sessions.backgroundPages('s').has('one'), false);
  assert.equal(f.sessions.backgroundPages('s').has('two'), false);
  assert.equal(f.sessions.backgroundPages('s').has('user-tab-1'), true);

  const three = page(13, 'https://example.test/three');
  const four = page(14, 'https://example.test/four');
  f.backgroundPage('s', 'three', three);
  f.backgroundPage('s', 'four', four);
  const closedAll = await f.run({ action: 'close_tab', all: true, session_id: 's' });
  assert.equal(closedAll.text, 'Closed 2 background tabs: "three", "four".');
  assert.equal(three.isDestroyed(), true);
  assert.equal(four.isDestroyed(), true);
  assert.equal(kept.isDestroyed(), false, 'user-opened tab survives all:true');
  assert.equal((await f.run({ action: 'close_tab', all: true, session_id: 's' })).text, 'No background tabs are open.');
});
