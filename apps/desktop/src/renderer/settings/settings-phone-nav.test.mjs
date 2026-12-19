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
  const { root, document, window } = installTestDom(t, {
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
  const press = (key, init = {}) =>
    act(async () => {
      (document.activeElement || document.body).dispatchEvent(
        new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init })
      );
    });
  return { document, window, closed, press };
}

const title = (document) => document.querySelector('#mixdog-settings-title').textContent;
const back = (document) => document.querySelector('.mixdog-settings__close');
const rail = (document) => document.querySelector('.mixdog-settings__rail');
const panel = (document) => document.querySelector('.mixdog-settings__panel');
const body = (document) => document.querySelector('.mixdog-settings__body');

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

test('phone list view marks hidden body inert and Shift+Tab from Close lands on a visible category', async (t) => {
  const { document, press } = await renderPhoneSettings(t);
  const { FOCUSABLE_SELECTOR } = await import('./dialog-modality');
  assert.equal(body(document).hasAttribute('inert'), true, 'hidden body pane is inert on the list view');
  assert.equal(rail(document).hasAttribute('inert'), false, 'visible category list stays interactive');
  assert.ok(
    body(document).querySelectorAll(FOCUSABLE_SELECTOR).length > 0,
    'mounted body holds focusable controls that must be skipped while hidden'
  );
  const categories = [...rail(document).querySelectorAll('button')];
  assert.ok(categories.length > 1);
  assert.equal(document.activeElement, back(document), 'opening Settings focuses Close');

  await press('Tab', { shiftKey: true });
  assert.equal(
    document.activeElement,
    categories.at(-1),
    'Shift+Tab from Close lands on the last visible category instead of a hidden body control'
  );
  assert.equal(body(document).contains(document.activeElement), false);

  await press('Tab');
  assert.equal(document.activeElement, back(document), 'Tab from the last category wraps back to Close');

  await press('Tab');
  assert.equal(document.activeElement, categories[0], 'Tab from Close enters the first visible category');

  await press('Tab', { shiftKey: true });
  assert.equal(document.activeElement, back(document), 'Shift+Tab from the first category wraps back to Close');
});

test('entering a phone category marks the hidden rail inert, moves focus into the visible panel, and Escape steps back to the list', async (t) => {
  const { document, closed, press } = await renderPhoneSettings(t);
  const notifications = rail(document).querySelector('button[aria-label="Notifications"]');
  notifications.focus();
  await act(async () => notifications.click());

  assert.equal(title(document), 'Notifications');
  assert.equal(rail(document).hasAttribute('inert'), true, 'hidden category list is inert on a page view');
  assert.equal(body(document).hasAttribute('inert'), false, 'visible category body stays interactive');
  assert.equal(
    panel(document).contains(document.activeElement),
    true,
    'entering a category moves focus into the visible panel'
  );
  assert.equal(rail(document).contains(document.activeElement), false, 'focus does not remain on the hidden row');
  assert.equal(document.activeElement, back(document));

  await press('Tab', { shiftKey: true });
  assert.equal(
    panel(document).contains(document.activeElement),
    true,
    'Shift+Tab on a category page stays inside the visible panel'
  );
  assert.equal(rail(document).contains(document.activeElement), false);

  await press('Escape');
  assert.equal(closed.length, 0, 'first Escape returns from category detail to the list');
  assert.equal(title(document), 'Settings');
  assert.equal(body(document).hasAttribute('inert'), true);
  assert.equal(rail(document).hasAttribute('inert'), false);
  assert.equal(
    document.activeElement,
    notifications,
    'returning to the list restores focus to the triggering category'
  );

  await press('Escape');
  assert.equal(closed.length, 1, 'second Escape closes Settings from the list');
});

test('Escape closes phone settings directly when opened straight to a section', async (t) => {
  const { document, closed, press } = await renderPhoneSettings(t, 'providers');
  assert.equal(rail(document).hasAttribute('inert'), true);
  assert.equal(body(document).hasAttribute('inert'), false);
  await press('Escape');
  assert.equal(closed.length, 1);
});
