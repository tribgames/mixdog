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
// The row asks again a second after a change; a test decides when that is over.
const due = new Map();
const { setTimeout: realTimeout, clearTimeout: realClear } = window;
window.setTimeout = (callback, wait) => {
  if (wait !== 1000) return realTimeout(callback, wait);
  const id = {};
  due.set(id, callback);
  return id;
};
window.clearTimeout = (id) => due.delete(id) || realClear(id);

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { AppUpdateBanner } = await import('./AppUpdateBanner.tsx');
const { holdsUnsentInput } = await import('./unsent-input.ts');

const banner = () => document.querySelector('.app-update-banner');
const later = () =>
  act(async () => {
    // A change of the document is told in a microtask.
    await Promise.resolve();
    for (const [id, ask] of [...due]) {
      due.delete(id);
      ask();
    }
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

test('a page nobody touches is not asked again', async (t) => {
  let asked = 0;
  const stop = holdsUnsentInput(() => {
    asked += 1;
    return false;
  });
  t.after(stop);
  await stores('b', '1.5.9');
  await open(t);
  // The row itself has come into the page.
  await later();
  asked = 0;
  for (let second = 0; second < 5; second += 1) await later();
  assert.equal(asked, 0);
  for (const step of ['a', 'b', 'c']) await act(async () => document.body.setAttribute('data-step', step));
  await later();
  assert.equal(asked, 1, 'once, however much has changed');
  document.body.removeAttribute('data-step');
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
