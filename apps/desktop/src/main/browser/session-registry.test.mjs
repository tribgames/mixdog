import assert from 'node:assert/strict';
import test from 'node:test';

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
