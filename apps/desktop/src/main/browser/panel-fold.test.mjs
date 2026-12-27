import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import { createBrowserPageOwner } from './page-owner.ts';
import { createBrowserPanelFold } from './panel-fold.ts';
import { BrowserSessionRegistry } from './session-registry.ts';

let nextId = 1;

function fakePage(url = 'about:blank') {
  const guest = new EventEmitter();
  guest.id = nextId++;
  guest.destroyed = false;
  guest.loads = [];
  guest.isDestroyed = () => guest.destroyed;
  guest.getURL = () => url;
  guest.loadURL = async (next) => {
    guest.loads.push(next);
  };
  guest.isLoadingMainFrame = () => false;
  guest.navigationHistory = { length: () => 1 };
  const window = new EventEmitter();
  window.closed = false;
  window.isDestroyed = () => window.closed;
  // The page's own window.close, a crash teardown or a destroy all end here.
  window.destroy = () => {
    if (window.closed) return;
    window.closed = true;
    guest.destroyed = true;
    window.emit('closed');
    guest.emit('destroyed');
  };
  return { window, guest };
}

/** The real registry, page owner (the pane's blank start page) and fold. */
function fixture(holdMs = 30) {
  const sessions = new BrowserSessionRegistry();
  const hides = [];
  const fold = createBrowserPanelFold({ sessions, hide: (sessionId) => hides.push(sessionId), holdMs });
  let created = 0;
  const owner = createBrowserPageOwner({
    sessions,
    create: () => {
      created += 1;
      return fakePage();
    },
    initialize() {},
  });
  // A panel's frame read (guest-lifecycle ensureGuest for a pane).
  const paneRead = (sessionId) => fold.panePage(sessionId, () => owner.ensure(sessionId));
  /** A background page as guest-lifecycle tracks it: its window's `closed`
   *  leaves the session (trackBackgroundPage). */
  const background = (sessionId, name, url) => {
    const page = fakePage(url);
    const entry = { ...page, lastUsedAt: 0, kind: 'agent' };
    sessions.setBackgroundPage(sessionId, name, entry);
    page.window.once('closed', () => sessions.deleteBackgroundPage(sessionId, name, entry));
    return page;
  };
  return { sessions, hides, fold, owner, paneRead, background, created: () => created };
}

test("a shown page that closes itself, the session's last, folds the panel", () => {
  const f = fixture();
  const at = f.background('s', 'at', 'https://alternativeto.net/manage-item/');
  f.sessions.selectGuest('s', at.guest);
  at.window.destroy();
  assert.deepEqual(f.hides, ['s']);

  // The same for the panel's own page closing itself, and only for the last page.
  const g = fixture();
  return g.paneRead('t').then((first) => {
    const helper = g.background('t', 'helper', 'https://example.test/helper');
    helper.window.destroy();
    assert.deepEqual(g.hides, [], 'the panel still has its page');
    first.emit('destroyed');
    assert.deepEqual(g.hides, ['t']);
  });
});
