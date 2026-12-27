import assert from 'node:assert/strict';
import test from 'node:test';

import { createBrowserCommandRunner } from './command-runner.ts';
import { createBrowserPageOwner } from './page-owner.ts';
import { BrowserSessionRegistry } from './session-registry.ts';
import { createBrowserSessionTabStrip } from './session-tab-strip.ts';
import { createBrowserTabs } from './tabs.ts';

function fixture() {
  const sessions = new BrowserSessionRegistry();
  let nextId = 0;
  const makeGuest = () => {
    const handlers = {};
    const guest = {
      id: ++nextId,
      url: 'about:blank',
      destroyed: false,
      loading: false,
      history: 1,
      isDestroyed: () => guest.destroyed,
      getURL: () => guest.url,
      getTitle: () => guest.url,
      isLoadingMainFrame: () => guest.loading,
      navigationHistory: { length: () => guest.history },
      invalidate() {},
      on: (event, handler) => {
        handlers[event] = handler;
      },
      once: (event, handler) => {
        handlers[event] = handler;
      },
      loadURL: async () => {},
      navigate(url) {
        guest.url = url;
        guest.history += 1;
        handlers['did-navigate']?.();
      },
    };
    const window = {
      isDestroyed: () => guest.destroyed,
      destroy() {
        guest.destroyed = true;
        handlers.destroyed?.();
      },
    };
    return { guest, window };
  };
  const gate = { busy: false };
  const owner = createBrowserPageOwner({ sessions, create: makeGuest, initialize() {}, busy: () => gate.busy });
  const popup = (name = 'popup-1') => {
    const page = makeGuest();
    const entry = { guest: page.guest, window: page.window, kind: 'popup', lastUsedAt: 0 };
    sessions.setBackgroundPage('s', name, entry);
    return page.guest;
  };
  const tabs = createBrowserTabs({
    visibleGuests: (id) => sessions.visibleGuests(id),
    backgroundPages: (id) => sessions.backgroundPages(id),
    ensureOffscreen: (id, name) => {
      const page = makeGuest();
      const entry = { guest: page.guest, window: page.window, kind: 'agent', lastUsedAt: 0 };
      sessions.setBackgroundPage(id, name, entry);
      return entry;
    },
    pageId: (guest) => `p${guest.id}`,
    currentGuest: (id) => sessions.currentGuest(id),
    selectGuest: (id, guest) => sessions.selectGuest(id, guest),
    closeGuest() {},
  });
  const strip = createBrowserSessionTabStrip({
    tabs,
    currentGuest: (id) => sessions.currentGuest(id),
    lifecycle: { claimPage: owner.claim, replacementPage: owner.replacement },
    pageId: (guest) => `p${guest.id}`,
    retainGuest() {},
  });
  // The page the host makes on its own: the pane opening first, or an agent
  // command that needs one, are the same call.
  const agentCreates = () => owner.ensure('s');
  const runner = createBrowserCommandRunner({
    state: {
      peek: () => undefined,
      for: () => ({}),
      pageId: (page) => `p${page.id}`,
      redactText: (_guest, text) => text,
    },
    approvals: { approve: async () => {} },
    browserSessions: sessions,
    lifecycle: {
      restoreSession: async () => {},
      recoverCrashedGuest: async () => {},
      discardUntouchedBlank: owner.discardUntouchedBlank,
    },
    tabs,
    downloads: {},
    taskLifecycle: { begin() {}, use() {} },
    retainGuest() {},
    drivePage: () => () => {},
    assertNoTakeover() {},
    services: {
      cdp: { waitForIdle: async () => {} },
      reply: {
        dialogResult: () => null,
        refRecoveryFor: () => undefined,
        snapshotResult: async () => ({ text: 'ok' }),
      },
      settle: {},
    },
  });
  /** One agent command on the session's tab `helper` (an agent-kind page). */
  const runHelper = (turn, extra) =>
    runner({ action: 'snapshot', session_id: 's', turn_id: turn, tab: 'helper', ...extra });
  return { sessions, owner, popup, strip, agentCreates, gate, runHelper };
}

test('the person starts typing in the address bar of the pane-created blank: the agent moving to a popup keeps it', async () => {
  const f = fixture();
  const blank = await f.owner.ensure('s'); // the pane opened first
  // What the pane sends on a click or key in the address bar: the user's own
  // select of the tab it is already showing.
  f.strip.select('s', `p${blank.id}`);
  const popup = f.popup();
  f.sessions.setAgentPage('s', popup, 1);
  assert.equal(f.owner.discardUntouchedBlank('s', popup), false);
  assert.equal(blank.destroyed, false);
  assert.equal(f.sessions.currentGuest('s'), blank, 'the person stays where they are working');
});

test('a real page the person is on is kept when a hidden helper opens, and the agent page is selected once it reveals it', async () => {
  const f = fixture();
  const real = await f.owner.ensure('s');
  real.navigate('https://example.test/'); // claimed: no longer a placeholder
  await f.runHelper(1, { background: true });
  const helper = f.sessions.backgroundPages('s').get('helper').guest;
  assert.equal(real.destroyed, false);
  assert.equal(f.sessions.currentGuest('s'), real, 'a hidden helper does not take the selection');
  assert.equal(f.sessions.agentPage('s'), null, 'and is not followed');
  await f.runHelper(2, { background: false });
  assert.equal(f.sessions.currentGuest('s'), helper, 'the revealed agent page is the selected tab');
  assert.equal(f.sessions.agentPage('s').guest, helper);
  assert.equal(real.destroyed, false);
  assert.deepEqual(f.sessions.visibleGuests('s'), [real], "the person's page stays a tab");
});
