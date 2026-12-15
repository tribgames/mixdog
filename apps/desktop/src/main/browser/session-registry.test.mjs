import assert from 'node:assert/strict';
import test from 'node:test';

import { createBrowserCommandQueue } from './command-queue.ts';
import { createBrowserTabs } from './tabs.ts';
import { BrowserSessionRegistry, browserSessionId } from './session-registry.ts';

function guest(id) {
  return {
    id,
    destroyed: false,
    repaints: 0,
    isDestroyed() {
      return this.destroyed;
    },
    invalidate() {
      this.repaints += 1;
    },
  };
}

test('browser session ids default only when omitted and reject unsafe owners', () => {
  assert.equal(browserSessionId(undefined), 'browser');
  assert.equal(browserSessionId(' session_1 '), 'session_1');
  assert.throws(() => browserSessionId('session:other'), /session_id is invalid/);
});

test('listeners hear which turn finished and which session was released', () => {
  const registry = new BrowserSessionRegistry();
  const heard = [];
  registry.onTurnFinished((sessionId, turn) => heard.push(['finished', sessionId, turn]));
  registry.onTurnForgotten((sessionId) => heard.push(['forgotten', sessionId]));
  registry.beginTurn('s', 4);
  registry.finishTurn('s', 4);
  registry.forgetTurn('s');
  assert.deepEqual(heard, [
    ['finished', 's', 4],
    ['forgotten', 's'],
  ]);
});

test('visible guests, active targets, and waiters are isolated by session', async () => {
  const registry = new BrowserSessionRegistry();
  const alpha = guest(1);
  const beta = guest(2);
  registry.registerVisibleGuest(alpha);
  registry.registerVisibleGuest(beta);

  let alphaWaiter = null;
  let betaWaiter = null;
  registry.waitForGuest('alpha', (value) => {
    alphaWaiter = value;
  });
  registry.waitForGuest('beta', (value) => {
    betaWaiter = value;
  });

  registry.bindVisibleGuest('alpha', alpha.id, true);
  assert.equal(alphaWaiter, alpha);
  assert.equal(betaWaiter, null);
  assert.deepEqual(registry.visibleGuests('alpha'), [alpha]);
  assert.equal(registry.liveGuest('beta'), null);

  registry.bindVisibleGuest('beta', beta.id, false);
  assert.equal(betaWaiter, beta);
  assert.equal(registry.liveGuest('beta'), beta);
  assert.equal(registry.currentGuest('alpha'), alpha);
  assert.equal(alpha.repaints, 1);

  registry.unregisterVisibleGuest(alpha);
  assert.equal(registry.liveGuest('alpha'), null);
  assert.equal(registry.liveGuest('beta'), beta);
});

test('background tab names may repeat across browser sessions', () => {
  const registry = new BrowserSessionRegistry();
  const alphaGuest = {};
  const betaGuest = {};
  const alpha = { window: { webContents: alphaGuest }, guest: alphaGuest, lastUsedAt: 1, kind: 'agent' };
  const beta = { window: { webContents: betaGuest }, guest: betaGuest, lastUsedAt: 2, kind: 'agent' };
  registry.setBackgroundPage('alpha', 'research', alpha);
  registry.setBackgroundPage('beta', 'research', beta);

  assert.equal(registry.backgroundPages('alpha').get('research'), alpha);
  assert.equal(registry.backgroundPages('beta').get('research'), beta);
  assert.equal(registry.sessionIdForGuest(alphaGuest), 'alpha');
  assert.equal(registry.sessionIdForGuest(betaGuest), 'beta');
  assert.equal(registry.backgroundCount(), 2);
  assert.deepEqual(
    registry.allBackgroundEntries().map(([sessionId, name]) => [sessionId, name]),
    [
      ['alpha', 'research'],
      ['beta', 'research'],
    ]
  );

  assert.equal(registry.backgroundPageForGuest('alpha', alphaGuest), alpha);
  assert.equal(
    registry.backgroundPageForGuest('alpha', betaGuest),
    undefined,
    'a support page belongs to its own session only'
  );
  assert.equal(registry.backgroundPageForGuest('alpha', {}), undefined);
  registry.deleteBackgroundPage('alpha', 'research', alpha);
  assert.equal(registry.backgroundPageForGuest('alpha', alphaGuest), undefined);
});

test('closing the selected popup selects the page that opened it; an unselected one changes nothing', () => {
  const registry = new BrowserSessionRegistry();
  const primary = guest(1);
  registry.registerVisibleGuest(primary);
  registry.bindVisibleGuest('s', primary.id, true);
  const page = (id, opener) => {
    const contents = guest(id);
    return { window: { isDestroyed: () => false }, guest: contents, lastUsedAt: 1, kind: 'popup', opener };
  };
  const support = page(2);
  support.kind = 'user';
  registry.setBackgroundPage('s', 'user-tab-1', support);
  const popup = page(3, support.guest);
  registry.setBackgroundPage('s', 'popup-1', popup);

  registry.selectGuest('s', popup.guest);
  registry.deleteBackgroundPage('s', 'popup-1', popup);
  assert.equal(registry.currentGuest('s'), support.guest, 'its opener, not the first visible page');

  // window.close() destroys the page before its window reports closing.
  const again = page(4, support.guest);
  registry.setBackgroundPage('s', 'popup-2', again);
  registry.selectGuest('s', again.guest);
  again.guest.destroyed = true;
  assert.equal(registry.currentGuest('s'), support.guest);

  const unselected = page(5, support.guest);
  registry.setBackgroundPage('s', 'popup-3', unselected);
  registry.selectGuest('s', primary);
  registry.deleteBackgroundPage('s', 'popup-3', unselected);
  assert.equal(registry.currentGuest('s'), primary);

  const orphan = page(6, support.guest);
  registry.setBackgroundPage('s', 'popup-4', orphan);
  registry.selectGuest('s', orphan.guest);
  support.guest.destroyed = true;
  registry.deleteBackgroundPage('s', 'popup-4', orphan);
  assert.equal(registry.currentGuest('s'), primary, 'a closed opener leaves the usual fallback');
});

test('removing or moving an opener severs surviving popup opener references while keeping openerPageId', () => {
  const registry = new BrowserSessionRegistry();
  const primary = guest(1);
  registry.registerVisibleGuest(primary);
  registry.bindVisibleGuest('s', primary.id, true);
  const page = (id, opener, openerPageId) => {
    const contents = guest(id);
    return {
      window: { isDestroyed: () => false },
      guest: contents,
      lastUsedAt: 1,
      kind: 'popup',
      ...(openerPageId ? { openerPageId } : {}),
      ...(opener ? { opener } : {}),
    };
  };

  // Unregistering a visible opener severs the popup edge even while the guest is not destroyed yet.
  const fromVisible = page(2, primary, 'p1');
  registry.setBackgroundPage('s', 'popup-1', fromVisible);
  assert.equal(fromVisible.opener, primary);
  registry.unregisterVisibleGuest(primary);
  assert.equal(fromVisible.opener, undefined);
  assert.equal(fromVisible.openerPageId, 'p1');
  assert.equal(registry.currentGuest('s'), fromVisible.guest);

  // Moving a visible opener to another session severs opener edges in the session it left.
  registry.registerVisibleGuest(primary);
  registry.bindVisibleGuest('s', primary.id, true);
  assert.equal(fromVisible.opener, undefined, 're-attaching the old opener does not restore a severed edge');
  const beforeMove = page(3, primary, 'p1');
  registry.setBackgroundPage('s', 'popup-2', beforeMove);
  assert.equal(beforeMove.opener, primary);
  registry.bindVisibleGuest('other', primary.id, true);
  assert.equal(beforeMove.opener, undefined);
  assert.equal(beforeMove.openerPageId, 'p1');

  // Deleting a background opener severs surviving child popups and leaves fallback to live pages.
  registry.bindVisibleGuest('s', primary.id, true);
  const support = page(4);
  support.kind = 'user';
  registry.setBackgroundPage('s', 'user-tab-1', support);
  const fromBackground = page(5, support.guest, 'p4');
  registry.setBackgroundPage('s', 'popup-3', fromBackground);
  assert.equal(fromBackground.opener, support.guest);
  registry.selectGuest('s', fromBackground.guest);
  registry.deleteBackgroundPage('s', 'user-tab-1', support);
  assert.equal(fromBackground.opener, undefined);
  assert.equal(fromBackground.openerPageId, 'p4');
  registry.deleteBackgroundPage('s', 'popup-3', fromBackground);
  assert.equal(registry.currentGuest('s'), primary);

  // Replacing a background opener at the same slot severs surviving popups opened by the old guest.
  const oldBg = page(6);
  oldBg.kind = 'agent';
  registry.setBackgroundPage('s', 'research', oldBg);
  const fromReplaced = page(7, oldBg.guest, 'p6');
  registry.setBackgroundPage('s', 'popup-4', fromReplaced);
  assert.equal(fromReplaced.opener, oldBg.guest);
  const nextBg = page(8);
  nextBg.kind = 'agent';
  registry.setBackgroundPage('s', 'research', nextBg);
  assert.equal(fromReplaced.opener, undefined);
  assert.equal(fromReplaced.openerPageId, 'p6');
  assert.equal(registry.sessionIdForGuest(oldBg.guest), undefined);

  // Already-destroyed openers are not kept, destroyed openers drop on read, and clearing drops remaining edges.
  const deadOpener = guest(9);
  deadOpener.destroyed = true;
  const fromDead = page(10, deadOpener, 'p9');
  registry.setBackgroundPage('s', 'popup-5', fromDead);
  assert.equal(fromDead.opener, undefined);
  assert.equal(fromDead.openerPageId, 'p9');

  const dying = page(11);
  dying.kind = 'agent';
  registry.setBackgroundPage('s', 'dying', dying);
  const fromDying = page(12, dying.guest, 'p11');
  registry.setBackgroundPage('s', 'popup-6', fromDying);
  assert.equal(fromDying.opener, dying.guest);
  dying.guest.destroyed = true;
  assert.equal(fromDying.opener, undefined);
  assert.equal(fromDying.openerPageId, 'p11');

  const livePopup = page(13, primary, 'p1');
  registry.setBackgroundPage('s', 'popup-7', livePopup);
  assert.equal(livePopup.opener, primary);
  registry.clearBackgroundPages();
  assert.equal(livePopup.opener, undefined);
  assert.equal(livePopup.openerPageId, 'p1');
});

test('Browser Use command queues serialize per session instead of globally', () => {
  const queue = createBrowserCommandQueue({
    chains: new Map(),
    pendingReads: new Map(),
    sessionId: (command) => browserSessionId(command.session_id),
    backgroundEntryByPageId: () => null,
    run: async () => ({ text: 'ok' }),
    bounded: async (operation) => await operation,
    readOnlyActions: new Set(),
    commandTimeoutMs: 45_000,
  });

  assert.equal(queue.commandQueueKey({ action: 'navigate', session_id: 'alpha' }), 'session:alpha:foreground');
  assert.equal(
    queue.commandQueueKey({
      action: 'navigate',
      session_id: 'beta',
      background: true,
      tab: 'research',
    }),
    'session:beta:background:research'
  );
});

test('tab listing and named background targeting cannot cross session owners', () => {
  const visible = new Map([
    [
      'alpha',
      [
        {
          id: 1,
          isDestroyed: () => false,
          getTitle: () => 'Alpha page',
          getURL: () => 'https://alpha.test/',
        },
      ],
    ],
    [
      'beta',
      [
        {
          id: 2,
          isDestroyed: () => false,
          getTitle: () => 'Beta page',
          getURL: () => 'https://beta.test/',
        },
      ],
    ],
  ]);
  const background = (id, title) => {
    const guest = {
      id,
      isDestroyed: () => false,
      getTitle: () => title,
      getURL: () => `https://${title.toLowerCase()}.test/`,
    };
    return {
      guest,
      window: { isDestroyed: () => false, webContents: guest },
      lastUsedAt: 1,
      kind: 'agent',
    };
  };
  const backgrounds = new Map([
    ['alpha', new Map([['research', background(3, 'Alpha background')]])],
    ['beta', new Map([['research', background(4, 'Beta background')]])],
  ]);
  const tabs = createBrowserTabs({
    visibleGuests: (sessionId) => visible.get(sessionId) ?? [],
    backgroundPages: (sessionId) => backgrounds.get(sessionId) ?? new Map(),
    backgroundEntryByPageId: () => null,
    ensureOffscreen: (sessionId, name) => backgrounds.get(sessionId).get(name),
    destroyBackgroundPage: () => {},
    pageId: (entry) => `p${entry.id}`,
    currentGuest: (sessionId) => visible.get(sessionId)?.[0] ?? null,
    selectGuest: () => {},
  });

  const alphaList = tabs.listTabs('alpha').text;
  assert.match(alphaList, /Alpha page/);
  assert.match(alphaList, /Alpha background/);
  assert.doesNotMatch(alphaList, /Beta/);
  assert.equal(tabs.resolveTargetGuest('beta', false, 'research').guest.id, 4);
});

test('turn-less beginTurn calls after a finished turn never reopen it', () => {
  const registry = new BrowserSessionRegistry();
  registry.beginTurn('s', 1);
  registry.finishTurn('s', 1, 5_000);
  registry.beginTurn('s', 0);
  registry.beginTurn('s', -1);
  assert.equal(registry.turnLive('s'), false);
  assert.equal(registry.turnFinishedAt('s'), 5_000);
});

test('unknown turn ends leave running turns live, while known turn ends clear older turns and keep newer ones live', () => {
  const registry = new BrowserSessionRegistry();
  const heard = [];
  registry.onTurnFinished((sessionId, turn) => heard.push([sessionId, turn]));

  // An end for a turn that was never recorded as started is ignored while another turn is live.
  registry.beginTurn('mismatch', 5);
  assert.equal(registry.turnLive('mismatch'), true);
  registry.finishTurn('mismatch', 3, 2_000);
  assert.equal(registry.turnLive('mismatch'), true);
  assert.equal(registry.turnFinishedAt('mismatch'), undefined);
  registry.finishTurn('mismatch', 6, 2_500);
  assert.equal(registry.turnLive('mismatch'), true);
  assert.equal(registry.turnFinishedAt('mismatch'), undefined);
  registry.finishTurn('mismatch', 5, 6_000);
  assert.equal(registry.turnLive('mismatch'), false);
  assert.equal(registry.turnFinishedAt('mismatch'), 6_000);

  // End arriving before begin for the same turn keeps it finished.
  registry.finishTurn('early-end', 2, 3_000);
  registry.beginTurn('early-end', 2);
  assert.equal(registry.turnLive('early-end'), false);
  assert.equal(registry.turnFinishedAt('early-end'), 3_000);

  // Two genuinely overlapping turns: ending the earlier one keeps the newer one live until it ends too.
  registry.beginTurn('overlap', 1);
  registry.beginTurn('overlap', 2);
  registry.finishTurn('overlap', 1, 4_000);
  assert.equal(registry.turnLive('overlap'), true);
  assert.equal(registry.turnFinishedAt('overlap'), undefined);
  registry.finishTurn('overlap', 2, 5_000);
  assert.equal(registry.turnLive('overlap'), false);
  assert.equal(registry.turnFinishedAt('overlap'), 5_000);

  // Ending a known turn cleans up every live turn <= N while leaving newer live turns running.
  registry.beginTurn('cleanup', 1);
  registry.beginTurn('cleanup', 2);
  registry.beginTurn('cleanup', 3);
  registry.finishTurn('cleanup', 2, 7_000);
  assert.equal(registry.turnLive('cleanup'), true);
  assert.equal(registry.turnFinishedAt('cleanup'), undefined);
  registry.finishTurn('cleanup', 1, 7_500);
  assert.equal(registry.turnLive('cleanup'), true);
  registry.finishTurn('cleanup', 3, 8_000);
  assert.equal(registry.turnLive('cleanup'), false);
  assert.equal(registry.turnFinishedAt('cleanup'), 8_000);

  // Ending the highest known turn clears all older live turns in one step.
  registry.beginTurn('cleanup-all', 1);
  registry.beginTurn('cleanup-all', 2);
  registry.finishTurn('cleanup-all', 2, 9_000);
  assert.equal(registry.turnLive('cleanup-all'), false);
  assert.equal(registry.turnFinishedAt('cleanup-all'), 9_000);

  assert.deepEqual(heard, [
    ['mismatch', 5],
    ['early-end', 2],
    ['overlap', 1],
    ['overlap', 2],
    ['cleanup', 2],
    ['cleanup', 3],
    ['cleanup-all', 2],
  ]);
});

test('session registry records each turn begin and finish with its turn number in diagnostics', () => {
  const events = [];
  const registry = new BrowserSessionRegistry((event, data) => events.push([event, data]));
  registry.beginTurn('sess_home_agent-12c3dee5bf', 2);
  registry.beginTurn('sess_home_agent-12c3dee5bf', 2);
  registry.finishTurn('sess_home_agent-12c3dee5bf', 2, 10_000);
  registry.beginTurn('sess_home_agent-12c3dee5bf', 3);
  registry.endLinkTurns('sess_home_agent-12c3dee5bf', 20_000);
  assert.deepEqual(events, [
    ['browser-turn-begin', { session: 'c3dee5bf', turn: 2 }],
    ['browser-turn-finish', { session: 'c3dee5bf', turn: 2, liveTurns: 0 }],
    ['browser-turn-begin', { session: 'c3dee5bf', turn: 3 }],
    ['browser-turn-finish', { session: 'c3dee5bf', turn: 3, reason: 'link-closed' }],
  ]);
});
