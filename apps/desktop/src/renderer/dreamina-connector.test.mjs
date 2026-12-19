import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Event'],
  actEnvironment: false,
});
globalThis.React = React;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const { createRoot } = await import('react-dom/client');
const { useDreaminaConnector } = await import('./dreamina-connector.ts');
const { CONNECTORS_CHANGED_EVENT } = await import('./connector-connect.ts');

test('a Dreamina connection made in another view reaches the Studio balance', async () => {
  let connected = false;
  window.mixdogDesktop = {
    invokeCapability: async ({ capability }) => ({
      value:
        capability === 'getDreaminaConnector' ? { connected, account: connected ? { credits: 58730 } : null } : null,
    }),
  };
  let state = null;
  function Probe() {
    state = useDreaminaConnector(true);
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Probe)));
    await waitFor(() => state.status?.connected === false);
    connected = true;
    window.dispatchEvent(new Event(CONNECTORS_CHANGED_EVENT));
    await waitFor(() => state.status?.account?.credits === 58730);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  }
});

test('saving a new credit limit in Settings updates an open Studio hook at once', async () => {
  let creditLimit = 100;
  window.mixdogDesktop = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'setDreaminaConnector' && args?.[0]?.creditLimit) {
        creditLimit = args[0].creditLimit;
      }
      return {
        value: {
          installed: true,
          version: '1.4.0',
          signedIn: true,
          account: { name: 'jaeyoung', credits: 0 },
          accountError: null,
          connected: true,
          needsReconnect: false,
          creditLimit,
          signIn: null,
          update: null,
          error: null,
        },
      };
    },
  };
  let studio = null;
  let settings = null;
  function Both() {
    studio = useDreaminaConnector(true);
    settings = useDreaminaConnector(true);
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Both)));
    await waitFor(() => studio.status?.creditLimit === 100 && settings.status?.creditLimit === 100);
    await act(async () => {
      await settings.update({ creditLimit: 250 });
    });
    await waitFor(() => studio.status?.creditLimit === 250);
    await act(async () => {
      await settings.update({ creditLimit: 50 });
    });
    await waitFor(() => studio.status?.creditLimit === 50);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  }
});

test('a status read still on its way when a new limit is saved does not bring the old limit back', async () => {
  let creditLimit = 100;
  let hold = false;
  let release = () => {};
  window.mixdogDesktop = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === 'setDreaminaConnector') creditLimit = args[0].creditLimit;
      const value = { connected: true, creditLimit };
      if (capability === 'getDreaminaConnector' && hold) {
        hold = false;
        await new Promise((resolve) => {
          release = resolve;
        });
      }
      return { value };
    },
  };
  let studio = null;
  let settings = null;
  function Both() {
    studio = useDreaminaConnector(true);
    settings = useDreaminaConnector(false);
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Both)));
    await waitFor(() => studio.status?.creditLimit === 100);
    hold = true;
    let stale = null;
    await act(async () => {
      stale = studio.refresh();
    });
    await waitFor(() => !hold);
    await act(async () => {
      await settings.update({ creditLimit: 250 });
    });
    await waitFor(() => studio.status?.creditLimit === 250);
    release();
    await act(async () => {
      await stale;
    });
    assert.equal(studio.status?.creditLimit, 250);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  }
});

test('DreaminaConnectorRow and DreaminaConnectorDetail show numeric 0 balance, balance error, and live Reconnect state', async () => {
  const { DreaminaConnectorDetail, DreaminaConnectorRow } = await import('./settings/dreamina-connector.tsx');
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const noop = async () => {};
  const baseStatus = {
    installed: true,
    version: '1.4.0',
    signedIn: true,
    account: { name: 'jaeyoung', credits: 0 },
    accountError: null,
    connected: true,
    needsReconnect: false,
    creditLimit: 100,
    signIn: null,
    error: null,
  };
  try {
    // Numeric 0 balance renders in detail and row tooltip (not hidden by falsy check).
    await act(async () =>
      root.render(
        React.createElement(DreaminaConnectorDetail, {
          state: { status: baseStatus, busy: false, error: '', refresh: noop, update: noop },
          locked: false,
          onClose: () => {},
        })
      )
    );
    if (!document.body.textContent.includes('Credits 0')) {
      throw new Error(`Expected numeric 0 balance to render, got: ${document.body.textContent}`);
    }

    // Balance unavailable reason renders visibly in detail.
    await act(async () =>
      root.render(
        React.createElement(DreaminaConnectorDetail, {
          state: {
            status: { ...baseStatus, account: null, accountError: 'Could not read credit balance: upstream timeout' },
            busy: false,
            error: '',
            refresh: noop,
            update: noop,
          },
          locked: false,
          onClose: () => {},
        })
      )
    );
    // An unclassified reason (no code, only words) reads as it is.
    if (!document.body.textContent.includes('Could not read credit balance: upstream timeout')) {
      throw new Error(`Expected accountError to render, got: ${document.body.textContent}`);
    }

    // Signed out while previously connected shows direct Reconnect (never Connected) in row and detail.
    const reconnectCalls = [];
    const reconnectState = {
      status: {
        ...baseStatus,
        signedIn: false,
        account: null,
        connected: false,
        needsReconnect: true,
        error: 'Sign in again',
      },
      busy: false,
      error: '',
      refresh: noop,
      update: async (input) => {
        reconnectCalls.push(input);
      },
    };
    await act(async () =>
      root.render(
        React.createElement(DreaminaConnectorRow, {
          state: reconnectState,
          locked: false,
          onOpen: () => {},
        })
      )
    );
    if (host.textContent.includes('Connected') || !host.textContent.includes('Reconnect')) {
      throw new Error(`Expected Reconnect state without Connected tag, got: ${host.textContent}`);
    }
    const reconnectButton = Array.from(host.querySelectorAll('button')).find(
      (b) => b.textContent?.trim() === 'Reconnect'
    );
    if (!reconnectButton) {
      throw new Error(`Expected direct Reconnect button in row, got: ${host.textContent}`);
    }
    await act(async () => {
      reconnectButton.click();
    });
    if (reconnectCalls.length !== 1 || reconnectCalls[0]?.connected !== true) {
      throw new Error(
        `Expected Reconnect button to call update({ connected: true }), got: ${JSON.stringify(reconnectCalls)}`
      );
    }

    // A computer without the CLI offers Install in the row and the dialog; it connects, which installs first.
    const installCalls = [];
    const missingState = {
      status: { ...baseStatus, installed: false, version: null, signedIn: false, account: null, connected: false },
      busy: false,
      error: '',
      refresh: noop,
      update: async (input) => {
        installCalls.push(input);
      },
    };
    for (const component of [DreaminaConnectorRow, DreaminaConnectorDetail]) {
      await act(async () =>
        root.render(
          React.createElement(component, { state: missingState, locked: false, onOpen: () => {}, onClose: () => {} })
        )
      );
      const installButton = Array.from(document.body.querySelectorAll('button')).find(
        (b) => b.textContent?.trim() === 'Install'
      );
      if (!installButton) throw new Error(`Expected an Install button, got: ${document.body.textContent}`);
      await act(async () => {
        installButton.click();
      });
    }
    if (installCalls.length !== 2 || installCalls.some((input) => input.connected !== true)) {
      throw new Error(`Expected Install to call update({ connected: true }), got: ${JSON.stringify(installCalls)}`);
    }

    // Transient auth status timeout (connected: true, signedIn: false, needsReconnect: false) offers Retry, not Reconnect.
    let retryClicks = 0;
    await act(async () =>
      root.render(
        React.createElement(DreaminaConnectorRow, {
          state: {
            status: {
              ...baseStatus,
              signedIn: false,
              connected: true,
              needsReconnect: false,
              error: 'Dreamina timed out.',
            },
            busy: false,
            error: '',
            refresh: async () => {
              retryClicks += 1;
            },
            update: noop,
          },
          locked: false,
          onOpen: () => {},
        })
      )
    );
    if (host.textContent.includes('Reconnect')) {
      throw new Error(`Expected Retry state without Reconnect when needsReconnect is false, got: ${host.textContent}`);
    }
    const retryButton = Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.trim() === 'Retry');
    if (!retryButton) {
      throw new Error(`Expected Retry button on transient status timeout, got: ${host.textContent}`);
    }
    await act(async () => {
      retryButton.click();
    });
    assert.equal(retryClicks, 1);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('concurrent Dreamina status refreshes share one host call and self-announced transitions do not refetch', async () => {
  let reads = 0;
  let release = () => {};
  let announced = 0;
  let nextValue = {
    connected: false,
    creditLimit: 100,
    signIn: { url: 'https://example.test', code: 'ABCD', expiresAt: '' },
  };
  const onAnnounce = () => {
    announced += 1;
  };
  window.addEventListener(CONNECTORS_CHANGED_EVENT, onAnnounce);
  window.mixdogDesktop = {
    invokeCapability: async ({ capability }) => {
      assert.equal(capability, 'getDreaminaConnector');
      reads += 1;
      await new Promise((resolve) => {
        release = resolve;
      });
      return { value: nextValue };
    },
  };
  let studio = null;
  let settings = null;
  function Both() {
    studio = useDreaminaConnector(true);
    settings = useDreaminaConnector(true);
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Both)));
    await waitFor(() => reads === 1);
    // An extra refresh while the first is in flight joins it instead of spawning another CLI call.
    const extra = studio.refresh();
    assert.equal(reads, 1);
    release();
    await act(async () => {
      await extra;
    });
    await waitFor(() => studio.status?.connected === false && settings.status?.connected === false);
    assert.equal(reads, 1);
    assert.equal(announced, 0);

    // When sign-in finishes and connected flips to true, CONNECTORS_CHANGED_EVENT fires once for other views
    // without triggering a redundant getDreaminaConnector call.
    nextValue = { connected: true, creditLimit: 100, signIn: null };
    let finish = null;
    await act(async () => {
      finish = settings.refresh();
    });
    await waitFor(() => reads === 2);
    release();
    await act(async () => {
      await finish;
    });
    await waitFor(() => studio.status?.connected === true && settings.status?.connected === true);
    assert.equal(announced, 1);
    assert.equal(reads, 2);
  } finally {
    window.removeEventListener(CONNECTORS_CHANGED_EVENT, onAnnounce);
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  }
});

test('an external CONNECTORS_CHANGED_EVENT starts a fresh Dreamina read instead of reusing a stale in-flight read', async () => {
  const pending = [];
  window.mixdogDesktop = {
    invokeCapability: ({ capability }) => {
      assert.equal(capability, 'getDreaminaConnector');
      return new Promise((resolve) => {
        pending.push((value) => resolve({ value }));
      });
    },
  };
  let state = null;
  function Probe() {
    state = useDreaminaConnector(true);
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Probe)));
    await waitFor(() => pending.length === 1);
    const staleAnswer = pending.shift();

    // Another view announces a connector change while the first read is still pending.
    await act(async () => {
      window.dispatchEvent(new Event(CONNECTORS_CHANGED_EVENT));
    });
    await waitFor(() => pending.length === 1);
    const freshAnswer = pending.shift();

    await act(async () => freshAnswer({ connected: true, creditLimit: 200, signIn: null }));
    await waitFor(() => state.status?.connected === true && state.status?.creditLimit === 200);

    // The stale pre-event read settling later must not overwrite the fresh status.
    await act(async () => staleAnswer({ connected: false, creditLimit: 100, signIn: null }));
    assert.equal(state.status?.connected, true);
    assert.equal(state.status?.creditLimit, 200);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    delete window.mixdogDesktop;
  }
});
