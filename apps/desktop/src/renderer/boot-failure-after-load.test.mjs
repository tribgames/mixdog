import test from 'node:test';
import assert from 'node:assert/strict';
import { VirtualConsole } from 'jsdom';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const FAILURE = {
  message: 'core is not ready: the core ended before serving (exited with code 2): mixdogd: no manifest',
  exitCode: 2,
  stderrPath: 'C:\\data\\daemon-crash\\core-1.stderr.log',
  blocked: null,
};

// A core that ends after the window opened, and whose start then ends the same way twice, is not started again until the person
// asks. Its Try again must not reload the opened window: the window's waiting open asks again by itself once main withdraws the
// failure, and a reload loses what the composer holds.
test('a launch main stopped after the window opened is the failure card; Try again brings the same workspace back', async (t) => {
  const virtualConsole = new VirtualConsole();
  const navigations = [];
  virtualConsole.on('jsdomError', (error) => {
    if (/navigation/i.test(error.message)) navigations.push(error.message);
  });
  const { root, document } = installTestDom(t, {
    rootId: 'root',
    expose: ['Element', 'HTMLElement', 'Node', 'MutationObserver'],
    jsdom: { virtualConsole },
  });
  // The cover's fade and the link's grace are timers: step a mocked clock past them. Main's port delivery stays a real task.
  const realSetTimeout = globalThis.setTimeout;
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(window, 'setTimeout', (...args) => globalThis.setTimeout(...args));
  t.mock.method(window, 'clearTimeout', (id) => globalThis.clearTimeout(id));
  // Main as the window sees it (core-port/relay.ts): an open answered `launchFailed` while the failure stands, the last boot report
  // replayed to a new listener, and Try again withdrawing the failure.
  let failure = null;
  let last = null;
  let generation = 0;
  let deliver;
  const retries = [];
  const reportListeners = new Set();
  const tell = (report) => {
    last = report;
    for (const listener of [...reportListeners]) listener(report);
  };
  const host = { addEventListener: (_type, listener) => (deliver = listener) };
  const bridge = {
    open: async ({ slot }) => {
      if (failure) {
        tell({ progress: null, failure, updating: false });
        return { launchFailed: failure };
      }
      const opened = ++generation;
      realSetTimeout(() =>
        deliver({
          source: host,
          data: { type: 'mixdog-core-port', generation: opened, slot },
          ports: [{ onmessage: null, postMessage() {}, close() {} }],
        })
      );
      return { generation: opened };
    },
    onBootReport: (listener) => {
      reportListeners.add(listener);
      if (last) listener(last);
      return () => reportListeners.delete(listener);
    },
    retry: async () => {
      retries.push('retry');
      failure = null;
      tell({ progress: null, failure: null, updating: false });
    },
  };
  window.mixdogCorePort = bridge;
  window.__mixdogWindowShown = true;
  const sectionListeners = new Set();
  window.mixdogDesktop = {
    connection: { kind: 'local', name: 'MY-PC' },
    sections: {
      snapshot: async () => ({ status: 'ready', link: { attempt: 0, closed: null } }),
      subscribe: (listener) => {
        sectionListeners.add(listener);
        return () => sectionListeners.delete(listener);
      },
    },
  };
  const { createPortConnector } = await import('./core-direct/port-connector.ts');
  const { DesktopBootGate } = await import('./PaneSurfaceGate.tsx');
  const { ConnectionStatusBanner } = await import('./ConnectionStatusBanner.tsx');
  const { CORE_LINK_GRACE_MS } = await import('./core-link-store.ts');
  const { watchLocalCoreLink } = await import('./local-core-link.ts');
  const connector = createPortConnector(bridge, host);
  const wait = (ms) => act(async () => void t.mock.timers.tick(ms));
  const cover = () => document.querySelector('.desktop-boot-cover');
  const card = () => document.querySelector('.desktop-boot-cover .desktop-boot-failure');
  const banner = () => document.body.querySelector('.conn-link-banner')?.textContent ?? null;
  const content = () => document.querySelector('.desktop-boot-gate-content');
  const linkListeners = new Set();
  const connection = {
    status: 'reconnecting',
    onState: (listener) => {
      linkListeners.add(listener);
      return () => linkListeners.delete(listener);
    },
    link: () => ({ closed: null }),
  };
  const move = (status, attempt = 0) =>
    act(async () => {
      connection.status = status;
      for (const listener of [...linkListeners]) listener();
      for (const listener of [...sectionListeners])
        listener({ kind: 'status', status, link: { attempt, closed: null } });
    });
  // The connection's dial: the link is ready once the connector's open resolves.
  const sink = { frame() {}, closed() {} };
  const dial = () => connector.open({ id: 'local' }, sink).then(() => 'opened');
  await act(async () =>
    root.render(
      React.createElement(
        React.Fragment,
        null,
        React.createElement(
          DesktopBootGate,
          { ready: true, enabled: true },
          React.createElement('textarea', { className: 'composer-input', defaultValue: '' })
        ),
        React.createElement(ConnectionStatusBanner)
      )
    )
  );
  watchLocalCoreLink(connection);
  await act(async () => dial());
  await move('ready');
  await wait(350);
  assert.equal(cover(), null, 'the window opened');
  const composer = document.querySelector('textarea');
  composer.value = 'half-written reply';

  // The core ends; the start that follows ends the same way twice and main stops launching.
  await move('reconnecting', 2);
  await wait(CORE_LINK_GRACE_MS + 200);
  assert.match(banner(), /Reconnecting \(attempt 3\)/, 'a reconnect in progress is the banner');
  failure = FAILURE;
  let redial;
  await act(async () => {
    redial = dial();
  });
  await waitFor(card);
  assert.ok(card(), 'the failure card is shown over the opened window');
  assert.equal(card().querySelector('h2').textContent, 'Could not start');
  assert.match(card().querySelector('pre').textContent, /exited with code 2\): mixdogd: no manifest/);
  assert.match(card().querySelector('pre').textContent, /daemon-crash\\core-1\.stderr\.log/);
  assert.equal(cover().getAttribute('data-leaving'), null, 'the card is not faded out');
  assert.equal(content().hasAttribute('inert'), true, 'the workspace behind it takes no input');
  assert.equal(banner(), null, 'no endless reconnect banner beside it');
  assert.equal(await Promise.race([redial, Promise.resolve('waiting')]), 'waiting', 'the open waits on the failure');

  const action = card().querySelector('button');
  assert.equal(action.textContent, 'Try again');
  await act(async () => action.click());
  assert.deepEqual(retries, ['retry'], 'Try again asks main to launch the core');
  assert.equal(await act(async () => redial), 'opened', 'the waiting open asked again and opened');
  await move('ready');
  assert.equal(card(), null);
  assert.equal(content().hasAttribute('inert'), false);
  assert.deepEqual(navigations, [], 'the window was not reloaded');
  assert.equal(document.querySelector('textarea'), composer, 'the same workspace is back');
  assert.equal(composer.value, 'half-written reply', 'with what the composer held');
});
