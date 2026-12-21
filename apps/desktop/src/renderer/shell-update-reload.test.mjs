import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

import { SHELL_RELOAD_IDLE_MS, shellReloadDelay, useShellUpdateReload } from './use-shell-update-reload';
import { installShellUpdateState, SHELL_UPDATE_MESSAGE } from './shell-update-state';
import { holdsUnsentInput } from './unsent-input';

const idle = {
  pending: true,
  busy: false,
  hidden: false,
  unsent: false,
  idleFor: SHELL_RELOAD_IDLE_MS,
};

test('no pending deploy schedules nothing', () => {
  assert.equal(shellReloadDelay({ ...idle, pending: false }), null);
});

test('an app left alone adopts the deploy', () => {
  assert.equal(shellReloadDelay(idle), 0);
});

test('an app that is off screen adopts it without waiting for a pause', () => {
  assert.equal(shellReloadDelay({ ...idle, hidden: true, idleFor: 0 }), 0);
});

test('a running turn holds a visible reload back; unsent input holds it back everywhere', () => {
  assert.equal(shellReloadDelay({ ...idle, busy: true }), null);
  assert.equal(shellReloadDelay({ ...idle, unsent: true }), null);
  // Off screen a desktop-side turn is not interrupted, so the deploy applies.
  assert.equal(shellReloadDelay({ ...idle, hidden: true, busy: true }), 0);
  // Unsent input is never discarded, not even off screen.
  assert.equal(shellReloadDelay({ ...idle, hidden: true, idleFor: 0, unsent: true }), null);
});

test('a tap that may have ended the unsent input is looked at again after the pause', () => {
  assert.equal(shellReloadDelay({ ...idle, unsent: true, idleFor: 0 }), SHELL_RELOAD_IDLE_MS);
});

test('an app in use re-decides after the remaining pause', () => {
  assert.equal(shellReloadDelay({ ...idle, idleFor: 500 }), SHELL_RELOAD_IDLE_MS - 500);
});

test('a release received before React mounts is retained and waits for work to finish', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><body><main></main></body>',
    jsdom: { url: 'https://relay.test/' },
    expose: ['navigator', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement'],
  });
  const worker = new dom.window.EventTarget();
  let queries = 0;
  worker.controller = {
    postMessage: () => {
      queries += 1;
    },
  };
  Object.defineProperty(navigator, 'serviceWorker', { value: worker });
  let reloads = 0;
  const root = createRoot(document.querySelector('main'));
  function Probe({ busy }) {
    useShellUpdateReload({
      busy,
      reload: () => {
        reloads += 1;
      },
    });
    return null;
  }
  try {
    installShellUpdateState();
    worker.dispatchEvent(
      new dom.window.MessageEvent('message', {
        data: { type: SHELL_UPDATE_MESSAGE, version: 'new' },
      })
    );
    await act(async () => root.render(React.createElement(Probe, { busy: true })));
    assert.equal(reloads, 0);
    assert.ok(queries > 0);
    await act(async () => root.render(React.createElement(Probe, { busy: false })));
    assert.equal(reloads, 1);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('the desktop window, which no worker updates, listens for none of it', async (t) => {
  const { dom, window } = installTestDom(t, {
    html: '<!doctype html><body><main></main></body>',
    expose: ['HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement'],
    globals: { navigator: { userAgent: 'Mozilla/5.0 Chrome/140.0 Electron/43.0.0' } },
  });
  navigator.serviceWorker = new dom.window.EventTarget();
  const listened = [];
  const listen = window.addEventListener;
  window.addEventListener = (type, ...rest) => {
    listened.push(type);
    listen.call(window, type, ...rest);
  };
  function Probe() {
    useShellUpdateReload({ busy: false, reload: () => assert.fail('the desktop window reloaded') });
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  await act(async () => root.render(React.createElement(Probe)));
  const watched = ['input', 'click', 'cancel', 'change', 'pointerdown', 'keydown'];
  assert.deepEqual(
    listened.filter((type) => watched.includes(type)),
    []
  );
  await act(async () => root.unmount());
});

test('a deploy waits for unsent input, off screen too, and applies once a tap has sent it', async (t) => {
  const { dom, window } = installTestDom(t, {
    html: '<!doctype html><body><main></main></body>',
    jsdom: { url: 'https://relay.test/' },
    expose: ['navigator', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement'],
  });
  Object.defineProperty(navigator, 'serviceWorker', { value: new dom.window.EventTarget() });
  let visibility = 'visible';
  Object.defineProperty(document, 'visibilityState', { get: () => visibility });
  t.mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  const timers = [];
  window.setTimeout = (callback, ms) => timers.push({ callback, ms });
  window.clearTimeout = () => undefined;
  // The release announced to this module by the test above is still waiting: each mount is told of it.
  const release = holdsUnsentInput(() => true);
  t.after(release);
  let reloads = 0;
  function Probe() {
    useShellUpdateReload({ busy: false, reload: () => (reloads += 1) });
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  await act(async () => root.render(React.createElement(Probe)));
  visibility = 'hidden';
  document.dispatchEvent(new window.Event('visibilitychange'));
  visibility = 'visible';
  document.dispatchEvent(new window.Event('visibilitychange'));
  assert.equal(reloads, 0);

  window.dispatchEvent(new window.Event('pointerdown'));
  release();
  assert.deepEqual(
    timers.map(({ ms }) => ms),
    [SHELL_RELOAD_IDLE_MS]
  );
  t.mock.timers.setTime(1_000_000 + SHELL_RELOAD_IDLE_MS);
  timers[0].callback();
  assert.equal(reloads, 1);
  await act(async () => root.unmount());
});
