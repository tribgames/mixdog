import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

// A server window's boot reports are of this PC's core (its `pc` link), while the link its first screen follows is the server's. A
// PC start that failed while the server link reconnected covered the server workspace with a card about another machine.
test("a server window's workspace is not covered by this PC's failed start", async (t) => {
  const { root, document } = installTestDom(t, {
    rootId: 'root',
    expose: ['Element', 'HTMLElement', 'Node', 'MutationObserver'],
  });
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(window, 'setTimeout', (...args) => globalThis.setTimeout(...args));
  t.mock.method(window, 'clearTimeout', (id) => globalThis.clearTimeout(id));
  let report;
  window.mixdogCorePort = {
    open: async () => ({ generation: 1 }),
    onBootReport: (listener) => {
      report = listener;
      return () => {};
    },
    retry: async () => {},
  };
  window.__mixdogWindowShown = true;
  window.mixdogDesktop = { connection: { kind: 'ssh', name: 'build-box' } };
  const { DesktopBootGate } = await import('./PaneSurfaceGate.tsx');
  const { watchLocalCoreLink } = await import('./local-core-link.ts');
  const wait = (ms) => act(async () => void t.mock.timers.tick(ms));
  const listeners = new Set();
  const connection = {
    status: 'reconnecting',
    onState: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    link: () => ({ closed: null }),
  };
  const move = (status) =>
    act(async () => {
      connection.status = status;
      for (const listener of [...listeners]) listener();
    });
  await act(async () =>
    root.render(
      React.createElement(DesktopBootGate, { ready: true, enabled: true }, React.createElement('main', null, 'server'))
    )
  );
  watchLocalCoreLink(connection);
  await move('ready');
  await wait(350);
  assert.equal(document.querySelector('.desktop-boot-cover'), null, 'the server window opened');

  await move('reconnecting');
  await act(async () =>
    report({
      progress: null,
      updating: false,
      failure: {
        message: 'core is not ready: the core ended before serving (exited with code 2)',
        exitCode: 2,
        stderrPath: 'C:\\data\\daemon-crash\\core-1.stderr.log',
        blocked: null,
      },
    })
  );
  assert.equal(document.querySelector('.desktop-boot-failure'), null, "no card about this PC's core");
  assert.equal(
    document.querySelector('.desktop-boot-gate-content').hasAttribute('inert'),
    false,
    'the workspace stays usable'
  );
});
