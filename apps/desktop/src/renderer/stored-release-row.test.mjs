// The release the worker stored behind the open page: offered in one row, opened only by its button.
import assert from 'node:assert/strict';
import test from 'node:test';
import { VirtualConsole } from 'jsdom';
import { installTestDom } from './test-support/test-dom.mjs';

const reloads = [];
const virtualConsole = new VirtualConsole();
virtualConsole.on('jsdomError', (error) => reloads.push(error.message));
const { window, document, restore } = installTestDom(null, {
  html: '<!doctype html><head><meta name="mixdog-shell-version" content="a"></head><body></body>',
  jsdom: { url: 'https://relay.test/d/device/', virtualConsole },
  expose: ['navigator', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'localStorage', 'sessionStorage'],
});
test.after(() => restore());
const container = new window.EventTarget();
container.controller = { postMessage() {} };
Object.defineProperty(window.navigator, 'serviceWorker', { value: container });
// The row asks again on an interval; a test decides when it comes round.
const intervals = new Set();
window.setInterval = (callback) => {
  intervals.add(callback);
  return callback;
};
window.clearInterval = (callback) => intervals.delete(callback);

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { AppUpdateBanner } = await import('./AppUpdateBanner.tsx');
const { holdsUnsentInput } = await import('./unsent-input.ts');

const banner = () => document.querySelector('.app-update-banner');
const later = () =>
  act(async () => {
    for (const ask of intervals) ask();
  });
const click = (selector) => act(async () => banner().querySelector(selector).click());
const stores = (version, appVersion) =>
  act(async () =>
    container.dispatchEvent(
      new window.MessageEvent('message', { data: { type: 'mixdog:shell-updated', version, appVersion } })
    )
  );

/** The app opened anew. */
async function open(t) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(AppUpdateBanner)));
  const close = async () => {
    await act(async () => root.unmount());
    host.remove();
  };
  t.after(close);
  return close;
}

test.beforeEach(() => {
  reloads.length = 0;
});

test('a stored release is offered by its version, and nothing opens it but the button', async (t) => {
  await open(t);
  assert.equal(banner(), null);
  await stores('b', '1.5.9');
  assert.equal(banner().dataset.kind, 'release');
  assert.equal(banner().textContent, 'New version v1.5.9Update', 'the version and the button, no other text');
  assert.equal(banner().querySelector('.app-update-close').getAttribute('aria-label'), 'Dismiss update notice');

  let visibility = 'hidden';
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => visibility });
  document.dispatchEvent(new window.Event('visibilitychange'));
  visibility = 'visible';
  document.dispatchEvent(new window.Event('visibilitychange'));
  await later();
  assert.deepEqual(reloads, [], 'neither off screen nor left alone');

  await click('.mx-button');
  assert.equal(reloads.length, 1);
});

test('it waits while a reload would lose input, and comes once that is sent or removed', async (t) => {
  const release = holdsUnsentInput(() => true);
  t.after(release);
  await stores('b', '1.5.9');
  await open(t);
  assert.equal(banner(), null);
  await later();
  assert.equal(banner(), null);
  release();
  await later();
  assert.ok(banner());

  // Something attached since the row was last drawn: the press does not take it.
  const again = holdsUnsentInput(() => true);
  t.after(again);
  await click('.mx-button');
  assert.deepEqual(reloads, []);
  await later();
  assert.equal(banner(), null);
});

test('text the page keeps does not hold it back; the same text in any other field does', async (t) => {
  await stores('b', '1.5.9');
  await open(t);
  const field = document.createElement('textarea');
  document.body.append(field);
  t.after(() => field.remove());
  field.dataset.textKept = '';
  field.value = 'half a sentence';
  field.focus();
  await later();
  assert.ok(banner());
  delete field.dataset.textKept;
  await later();
  assert.equal(banner(), null);
});
