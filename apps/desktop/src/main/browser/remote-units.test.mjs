import assert from 'node:assert/strict';
import test from 'node:test';

import { BrowserGuestStateStore, browserLoadId } from './host-state.ts';
import { isPageInputControl, pageInputGuard } from './remote-input.ts';

const guestOf = (extra = {}) => ({
  isDestroyed: () => false,
  getURL: () => '',
  getTitle: () => 'T',
  isLoadingMainFrame: () => false,
  getZoomFactor: () => 1,
  navigationHistory: { canGoBack: () => true, canGoForward: () => false },
  ...extra,
});

test('isPageInputControl accepts only input controls', () => {
  for (const type of ['pointer', 'wheel', 'text', 'key', 'composition', 'composition-end']) {
    assert.equal(isPageInputControl({ type }), true);
  }
  for (const type of ['navigate', 'viewport', 'back']) assert.equal(isPageInputControl({ type }), false);
});

test('pageInputGuard throws once the page, document or crash state changed', () => {
  const state = new BrowserGuestStateStore();
  const guest = guestOf();
  state.for(guest);
  const documentId = browserLoadId(state, guest);
  let current = guest;
  const host = { currentGuest: () => current };
  const assertCurrent = pageInputGuard(state, host, 's', guest, documentId);
  assert.doesNotThrow(assertCurrent);
  assert.throws(pageInputGuard(state, host, 's', guest, 'other'), /page changed/);
  current = guestOf();
  assert.throws(assertCurrent, /page changed/);
  current = guest;
  state.for(guest).crashed = true;
  assert.throws(assertCurrent, /page changed/);
});
