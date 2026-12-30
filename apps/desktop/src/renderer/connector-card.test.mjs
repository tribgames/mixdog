// The chat connect card and the connect function: Gmail never takes the Google
// sign-in, a build without the built-in Google client shows the own-client note
// and never starts that sign-in, and the card's status text is not truncated.
import assert from 'node:assert/strict';
import test from 'node:test';
import { waitFor } from './test-support/wait-for.mjs';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Event', 'CustomEvent'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const calls = [];
let handlers = {};
window.mixdogDesktop = {
  setTitleBarDimmed() {},
  rendererDiagnostic() {},
  openExternal: async () => {},
  async invokeCapability({ capability, args }) {
    calls.push([capability, args]);
    const handler = handlers[capability];
    if (!handler) throw new Error(`unexpected ${capability}`);
    return { value: await handler(...(args || [])) };
  },
};

const { connectCatalogConnector, OPEN_CONNECTORS_EVENT } = await import('./connector-connect.ts');
const { ConnectorChatCard } = await import('./connector-card.tsx');
const { connectorById } = await import('../shared/core-src/runtime/shared/connector-catalog.mjs');

const started = () =>
  calls.filter(([capability]) => ['addMcpServer', 'beginMcpOAuthLogin'].includes(capability)).length;

async function render(element, drawn) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(element));
  await waitFor(() => drawn(host));
  return {
    host,
    async unmount() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

test('Gmail never takes the Google sign-in: not from the connect function, not from the chat card', async () => {
  calls.length = 0;
  handlers = { mcpStatus: () => ({ servers: [], googleClient: true }) };
  await assert.rejects(connectCatalogConnector(connectorById('gmail')), /app password only/);
  assert.equal(started(), 0);

  let opened = 0;
  window.addEventListener(OPEN_CONNECTORS_EVENT, () => {
    opened += 1;
  });
  const pane = await render(React.createElement(ConnectorChatCard, { id: 'gmail' }), (host) =>
    /app password/.test(host.textContent)
  );
  const card = pane.host.querySelector('[data-connector-card="gmail"]');
  assert.match(card.textContent, /app password/);
  assert.doesNotMatch(card.textContent, /Sign in in the browser/);
  await act(async () => {
    [...card.querySelectorAll('button')]
      .find((node) => node.textContent.trim() === 'Connect')
      .dispatchEvent(new window.MouseEvent('click', { bubbles: true }));
  });
  assert.equal(opened, 1, 'the Connectors tab (app-password dialog) opens');
  assert.equal(started(), 0);
  await pane.unmount();
});

test('another account is judged on its own client, not on a sibling that has one', async () => {
  const calendar = connectorById('google-calendar');
  const mine = { name: 'google-calendar', connector: 'google-calendar', enabled: true, ownClient: true };
  const other = { name: 'google-calendar-2', connector: 'google-calendar', enabled: true, authRequired: true };
  calls.length = 0;
  handlers = {
    mcpStatus: () => ({ servers: [mine, other], googleClient: false }),
    addMcpServer: () => ({}),
    beginMcpOAuthLogin: () => ({ flowId: 'f', state: 'pending', url: 'https://accounts.google.com/x' }),
    getMcpOAuthLoginStatus: () => ({ flowId: 'f', state: 'pending' }),
    cancelMcpOAuthLogin: () => ({ state: 'cancelled' }),
  };
  await assert.rejects(
    connectCatalogConnector(calendar, '', null, { server: 'google-calendar-2' }),
    /your own Google client/
  );
  await assert.rejects(connectCatalogConnector(calendar, '', null, { add: true }), /your own Google client/);
  assert.equal(started(), 0, 'neither a reconnect of the bare account nor a new account starts a login');
  await connectCatalogConnector(calendar, '', null, { server: 'google-calendar' });
  assert.deepEqual(calls.find(([capability]) => capability === 'beginMcpOAuthLogin')[1], ['google-calendar']);
  const { cancelConnectorLogin } = await import('./connector-connect.ts');
  cancelConnectorLogin('google-calendar');
});
