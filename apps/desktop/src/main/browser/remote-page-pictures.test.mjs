// What a paired device gets of the pages the PC's browser saw: pictures it can load, and word of those that came later.
import assert from 'node:assert/strict';
import test from 'node:test';

import { createBrowserCommandHost } from '../host/browser-command.ts';
import { createBrowserPageIdentityStore } from './page-identity.ts';
import { runBrowserRemoteRequest } from '../remote-browser-methods.ts';

const FAVICON = 'data:image/png;base64,AAAA';

test('a remote read makes the PC request nothing, whatever it asks, and answers only what the browser recorded', async () => {
  const previews = [];
  const store = createBrowserPageIdentityStore();
  store.update('https://known.test/', { title: 'Known', favicon: FAVICON });
  const host = {
    browserPageIdentity(url, preview = false) {
      if (preview) previews.push(url);
      return store.lookup(url);
    },
  };
  let serve;
  createBrowserCommandHost(
    { handleRequest: (_method, handler) => (serve = handler) },
    { execute: async () => assert.fail('not a tool action') },
    { remote: (method, args) => runBrowserRemoteRequest(host, method, args) }
  );
  const ask = (url) => serve({ action: 'pageIdentity', input: { url, preview: true } }, new AbortController().signal);
  assert.equal((await ask('https://known.test/')).title, 'Known');
  for (const url of ['https://unknown.test/', 'http://192.168.0.1/reboot', 'file:///C:/secret.png']) {
    assert.equal(await ask(url), null, url);
  }
  assert.deepEqual(previews, []);
});
