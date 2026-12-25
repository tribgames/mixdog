import assert from 'node:assert/strict';
import test from 'node:test';

import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, { actEnvironment: false });
const { installPreferenceSync } = await import('./preference-sync.ts');
const { getLinkOpenPlace, LINK_OPEN_PLACE_KEY, subscribeLinkOpenPlace } = await import(
  './link-open-place-preference.ts'
);
const { subscribeLinkPreview, getLinkPreview } = await import('./link-preview-preference.ts');

/** Another window of the app stores a value: it is in the storage, and this window hears of it. */
function storedElsewhere(key, newValue) {
  const { localStorage, StorageEvent } = dom.window;
  const oldValue = localStorage.getItem(key);
  localStorage.setItem(key, newValue);
  dom.window.dispatchEvent(new StorageEvent('storage', { key, oldValue, newValue }));
}

test('theme, UI size and a preference stored in another window are taken without a reload', () => {
  const remove = installPreferenceSync();
  const root = dom.window.document.documentElement;
  storedElsewhere('mixdog.desktop-theme-preference', 'white');
  assert.equal(root.dataset.mixdogTheme, 'light');
  storedElsewhere('mixdog.desktop.fonts.v1', JSON.stringify({ uiSize: 21 }));
  assert.equal(root.style.getPropertyValue('--mx-ui-scale'), '1.5');
  let heard = 0;
  subscribeLinkPreview(() => {
    heard += 1;
  });
  storedElsewhere('mixdog.desktop.link-preview.v1', 'off');
  assert.equal(heard, 1);
  assert.equal(getLinkPreview(), false);
  remove();
  storedElsewhere('mixdog.desktop.link-preview.v1', 'on');
  assert.equal(heard, 1);
});

test('the app links and files open with, chosen in another window, holds here at once', () => {
  const remove = installPreferenceSync();
  const heard = [];
  subscribeLinkOpenPlace(() => heard.push(getLinkOpenPlace()));
  storedElsewhere(LINK_OPEN_PLACE_KEY, 'default-app');
  storedElsewhere(LINK_OPEN_PLACE_KEY, 'inside');
  assert.deepEqual(heard, ['default-app', 'inside']);
  remove();
});

test('a separate window starts over for another language through main, which keeps what its content has', () => {
  let reloads = 0;
  dom.window.mixdogDesktop = { separate: { self: { reload: () => (reloads += 1) } } };
  const remove = installPreferenceSync();
  storedElsewhere('mixdog.desktop.ui-language.v1', 'en');
  assert.equal(reloads, 0);
  storedElsewhere('mixdog.desktop.ui-language.v1', 'ko');
  assert.equal(reloads, 1);
  remove();
});
