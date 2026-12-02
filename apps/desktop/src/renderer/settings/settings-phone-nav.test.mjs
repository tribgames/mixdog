// On a phone, Settings opens on its named category list; a row opens that page, and the header's back arrow returns
// to the list before it closes Settings. A page opened straight to a section (a link elsewhere) closes on back.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

function api() {
  return {
    async readCapabilities(requests) {
      return requests.map(() => ({ ok: true, value: null }));
    },
    async invokeCapability() {
      return { value: null, snapshot: null };
    },
    async listProviderModels() {
      return [];
    },
    async getSnapshot() {
      return null;
    },
    async getUpdaterState() {
      return { status: 'idle' };
    },
    async checkForDesktopUpdate() {
      return { status: 'idle' };
    },
    subscribeState: () => () => {},
    subscribeUpdaterState: () => () => {},
  };
}

async function renderPhoneSettings(t, initialSection = null) {
  const { root, document } = installTestDom(t, {
    rootId: 'root',
    expose: ['HTMLElement', 'Node', 'Element', 'KeyboardEvent', 'MutationObserver'],
  });
  document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  const closed = [];
  const { SettingsView } = await import('./SettingsView');
  await act(async () =>
    root.render(
      React.createElement(SettingsView, { api: api(), open: true, initialSection, onClose: () => closed.push(true) })
    )
  );
  return { document, closed };
}

const title = (document) => document.querySelector('#mixdog-settings-title').textContent;
const back = (document) => document.querySelector('.mixdog-settings__close');

test('phone settings: the list, a page it opens, back to the list, then out', async (t) => {
  const { document, closed } = await renderPhoneSettings(t);
  assert.equal(title(document), 'Settings');
  assert.equal(back(document).getAttribute('aria-label'), 'Close settings');
  await act(async () =>
    document.querySelector('.mixdog-settings__rail-group button[aria-label="Notifications"]').click()
  );
  assert.equal(title(document), 'Notifications');
  assert.equal(back(document).getAttribute('aria-label'), 'Back');
  await act(async () => back(document).click());
  assert.equal(title(document), 'Settings');
  assert.equal(closed.length, 0, 'back on a page returns to the list');
  await act(async () => back(document).click());
  assert.equal(closed.length, 1, 'back on the list closes Settings');
});

test('phone settings opened straight to a section close on back', async (t) => {
  const { document, closed } = await renderPhoneSettings(t, 'providers');
  assert.equal(title(document), 'Providers');
  assert.equal(back(document).getAttribute('aria-label'), 'Close settings');
  await act(async () => back(document).click());
  assert.equal(closed.length, 1);
});
