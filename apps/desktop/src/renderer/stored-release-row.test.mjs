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

test('closed, it stays away until the app is opened anew', async (t) => {
  const close = await open(t);
  await stores('b', '1.5.9');
  await click('.app-update-close');
  assert.equal(banner(), null);
  await stores('c', '1.6.0');
  await later();
  assert.equal(banner(), null);
  await close();
  await open(t);
  assert.equal(banner().querySelector('b').textContent, 'New version v1.6.0');
  assert.deepEqual(reloads, []);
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

test('a release that is gone again, or names no version, is not offered', async (t) => {
  await open(t);
  await stores('b', '1.5.9');
  assert.ok(banner());
  await stores('a', '1.5.8');
  assert.equal(banner(), null, 'the stored page is this page');
  await stores('c', '');
  assert.equal(banner(), null);
});

test('the app file goes first, in the same row; the release follows once it is closed', async (t) => {
  const calls = [];
  let state = { status: 'available', installed: '1.3.2', version: '1.4.0' };
  window.mixdogNative = {
    platform: 'android',
    version: '1',
    call: (method) => {
      calls.push(method);
      return Promise.resolve(state);
    },
  };
  t.after(() => delete window.mixdogNative);
  await stores('b', '1.5.9');
  await open(t);
  assert.equal(banner().dataset.kind, 'available');
  assert.equal(banner().textContent, 'New version v1.4.0Update');
  await click('.app-update-close');
  assert.equal(banner().dataset.kind, 'release');
  assert.equal(banner().textContent, 'New version v1.5.9Update');

  state = { ...state, status: 'ready' };
  await act(async () => window.dispatchEvent(new window.Event('mixdognativeupdate')));
  assert.equal(banner().textContent, 'New version v1.4.0Install');
  await click('.mx-button');
  assert.equal(calls.at(-1), 'installAppUpdate');
  assert.deepEqual(reloads, []);
});

test('the desktop window, which no worker updates, offers none and listens for none', async (t) => {
  await stores('b', '1.5.9');
  const asked = [];
  const { controller } = container;
  container.controller = { postMessage: (message) => asked.push(message) };
  Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: 'Chrome/140.0 Electron/43.0.0' });
  t.after(() => {
    delete window.navigator.userAgent;
    container.controller = controller;
  });
  await open(t);
  assert.equal(banner(), null);
  assert.deepEqual(asked, []);
});
