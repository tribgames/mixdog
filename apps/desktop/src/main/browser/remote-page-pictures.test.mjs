// What a paired device gets of the pages the PC's browser saw: pictures it can load, and word of those that came later.
import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { createBrowserCommandHost } from '../host/browser-command.ts';
import { createBrowserPageIdentityStore } from './page-identity.ts';
import { createDiskPageThumbnailStorage } from './page-thumbnail-disk.ts';
import { noteRemoteSiteChange, onRemoteSiteChange, remoteSiteChanges } from './remote-page-pictures.ts';
import { runBrowserRemoteRequest } from '../remote-browser-methods.ts';

const FAVICON = 'data:image/png;base64,AAAA';
const SHOT = 'data:image/jpeg;base64,U0hPVA==';

test('a page screenshot kept on the PC reaches a paired device as a picture it can load', async (t) => {
  const directory = await mkdtemp(join(tmpdir(), 'remote-page-pictures-'));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const thumbnails = createDiskPageThumbnailStorage(directory, {
    encrypt: async (text) => Buffer.from(text, 'utf8'),
    decrypt: async (data) => data.toString('utf8'),
  });
  t.after(() => thumbnails.dispose());
  const store = createBrowserPageIdentityStore({ thumbnails });
  const url = 'https://shot.test/page';
  store.update(url, { title: 'Page', favicon: FAVICON, thumbnail: SHOT });
  assert.match(store.lookup(url).thumbnail, /^mixdog-media:/, 'the PC itself loads it by an address of its own');

  const host = { browserPageIdentity: (asked) => store.lookup(asked) };
  assert.deepEqual(await runBrowserRemoteRequest(host, 'pageIdentity', [url]), {
    url,
    title: 'Page',
    favicon: FAVICON,
    thumbnail: SHOT,
  });

  await thumbnails.settled();
  await rm(directory, { recursive: true, force: true });
  assert.deepEqual(
    await runBrowserRemoteRequest(host, 'pageIdentity', [url]),
    { url, title: 'Page', favicon: FAVICON },
    'a screenshot that is gone is left out, not named by an address the device cannot load'
  );
});

test('only a new picture of a page a device asked about is told to devices', async (t) => {
  const store = createBrowserPageIdentityStore();
  const lookup = (url) => store.lookup(url);
  const host = { browserPageIdentity: lookup };
  let told = 0;
  t.after(onRemoteSiteChange(() => (told += 1)));
  const learn = (url, patch) => {
    store.update(url, patch);
    noteRemoteSiteChange(new URL(url).origin, lookup);
  };
  learn('https://unasked.test/', { favicon: FAVICON });
  assert.equal(told, 0, 'no device shows this site');

  assert.equal(await runBrowserRemoteRequest(host, 'pageIdentity', ['https://asked.test/']), null);
  learn('https://asked.test/login', { title: 'Sign in' });
  assert.equal(told, 0, 'a title is not a picture');
  learn('https://asked.test/login', { favicon: FAVICON });
  assert.equal(told, 1);
  learn('https://asked.test/login', { favicon: FAVICON, title: 'Again' });
  assert.equal(told, 1, 'the same picture again is no news');
  assert.deepEqual(
    remoteSiteChanges().map(([origin]) => origin),
    ['https://asked.test']
  );
});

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
