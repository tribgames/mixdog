// A site's icon on a paired phone: read from the PC over the phone's own connection, asked again when a lost link is back, and
// again when the PC's browser learns the icon after the answer.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { adapter } from './remote-protocol-page-identity.ts';
import { createRemoteApi } from './remote-shim-api.ts';
import { createRemoteShimContext } from './remote-shim-state.ts';
import { markRemoteLegLost, setRemoteConnectionState } from './remote-connection-state.ts';
import { installTestDom } from './test-support/test-dom.mjs';

const FAVICON = 'data:image/png;base64,AAAA';
const tab = { id: 'p1', title: 'A', url: 'https://a.test/x', active: true, loading: false, kind: 'page' };

test('a phone tab wears the icon the PC knows, also after a lost read and a later capture', async (t) => {
  const view = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'localStorage', 'location'] });
  const { BrowserTabStrip } = await import('./BrowserTabStrip.tsx');
  const { resetBrowserPageIdentityCache } = await import('./browser-page-identity.ts');
  t.after(resetBrowserPageIdentityCache);

  const requests = [];
  let answer = () => Promise.reject(new Error('the link is down'));
  const sections = new Map();
  const storeListeners = new Set();
  const client = {
    call: (method, params) => {
      requests.push([method, params]);
      return answer();
    },
    store: {
      section: (_section, key) => sections.get(key),
      subscribe: (listener) => {
        storeListeners.add(listener);
        return () => storeListeners.delete(listener);
      },
    },
  };
  const ctx = createRemoteShimContext();
  ctx.peerBrowserParity = true;
  ctx.fanOut = (listeners, value) => {
    for (const listener of listeners) listener(value);
  };
  const onClient = (listener) => {
    listener(client);
    return () => {};
  };
  const host = { ctx, client: () => client, declareLane() {}, onClient };
  ctx.call = (method, params = []) => Promise.resolve(adapter.calls[method](params, host));
  t.after(adapter.install(host));
  view.window.mixdogDesktop = createRemoteApi(ctx);

  setRemoteConnectionState('connected');
  await act(async () => markRemoteLegLost(true));
  await act(async () =>
    view.root.render(
      React.createElement(BrowserTabStrip, { tabs: [tab], onSelect: async () => {}, onClose: async () => {} })
    )
  );
  const icon = () => view.document.querySelector('img.browser-tab-favicon')?.getAttribute('src');
  assert.ok(view.document.querySelector('svg.lucide-globe'), 'a quiet icon while the PC cannot be asked');
  assert.deepEqual(requests, [['browser/command', { action: 'pageIdentity', input: { url: 'https://a.test/' } }]]);

  answer = async () => null;
  await act(async () => markRemoteLegLost(false));
  assert.equal(requests.length, 2, 'the lost read is asked again once');
  assert.equal(icon(), undefined);

  answer = async () => ({ url: 'https://a.test/', favicon: FAVICON });
  await act(async () => {
    sections.set('browserTabs', {
      value: {
        tabs: [],
        sites: [
          ['https://other.test', 1],
          ['https://a.test', 2],
        ],
      },
    });
    for (const listener of storeListeners) listener({ type: 'section', section: 'hostState', key: 'browserTabs' });
  });
  assert.equal(icon(), FAVICON);
  assert.equal(requests.length, 3);
  await act(async () => {
    for (const listener of storeListeners) listener({ type: 'section', section: 'hostState', key: 'browserTabs' });
    markRemoteLegLost(true);
    markRemoteLegLost(false);
  });
  assert.equal(requests.length, 3, 'the same news, and a link that comes back, ask for nothing that is known');
});
