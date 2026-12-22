// Studio's lane URLs across a reconnect: a session that went on (resumed) asks for nothing again; a new one makes the URLs again.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { markRemoteLegLost, setRemoteConnectionState } from './remote-connection-state.ts';
import { notifyMediaSessionChanged } from './remote-file-preview.ts';
import { useStudioMediaUrls } from './studio-media-urls.ts';
import { installTestDom } from './test-support/test-dom.mjs';

test('a resumed session re-requests no Studio thumbnail and probes nothing; a new session makes every URL again', async (t) => {
  const view = installTestDom(t, { rootId: 'root' });
  view.window.mixdogRemoteServer = 'https://relay.test';
  const probes = [];
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url) => {
    probes.push(String(url));
    return { ok: true };
  };
  t.after(() => {
    globalThis.fetch = realFetch;
  });
  let sid = 'one';
  const api = { mediaUrl: (id, variant) => `https://relay.test/media/${id}?variant=${variant}&sid=${sid}&enc=e2ee1` };
  const tileRenders = { a: 0, b: 0 };
  const Tile = React.memo(function Tile({ id, assetUrl }) {
    tileRenders[id] += 1;
    return React.createElement('img', { 'data-id': id, src: assetUrl(id, 'thumb') || undefined });
  });
  function Gallery() {
    const { assetUrl } = useStudioMediaUrls(api, true);
    return React.createElement(
      'div',
      null,
      React.createElement(Tile, { id: 'a', assetUrl }),
      React.createElement(Tile, { id: 'b', assetUrl })
    );
  }
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  await act(async () => view.root.render(React.createElement(Gallery)));
  await settle();
  const src = (id) => view.document.querySelector(`img[data-id="${id}"]`).getAttribute('src');
  assert.equal(src('a'), 'https://relay.test/media/a?variant=thumb&sid=one&enc=e2ee1');
  const shown = { probes: probes.length, renders: { ...tileRenders } };

  // The session was resumed (same sid) and the page's return announced the media session anyway.
  await act(async () => notifyMediaSessionChanged());
  await settle();
  assert.equal(probes.length, shown.probes, 'the lane is not probed again');
  assert.deepEqual(tileRenders, shown.renders, 'no tile is made again: no thumbnail is asked for again');

  sid = 'two';
  await act(async () => notifyMediaSessionChanged());
  await settle();
  assert.equal(probes.length, shown.probes + 1, 'a new session probes its lane once');
  assert.equal(src('a'), 'https://relay.test/media/a?variant=thumb&sid=two&enc=e2ee1', 'and makes the URLs on it');
  assert.equal(src('b'), 'https://relay.test/media/b?variant=thumb&sid=two&enc=e2ee1');
});

test('a lane that could not be reached while the link was down is used again once the session goes on', async (t) => {
  const view = installTestDom(t, { rootId: 'root' });
  view.window.mixdogRemoteServer = 'https://relay.test';
  let reachable = false;
  const realFetch = globalThis.fetch;
  globalThis.fetch = async () => {
    if (!reachable) throw new TypeError('Failed to fetch');
    return { ok: true };
  };
  t.after(() => {
    globalThis.fetch = realFetch;
  });
  setRemoteConnectionState('connected');
  markRemoteLegLost(true);
  const api = { mediaUrl: (id, variant) => `https://relay.test/media/${id}?variant=${variant}&sid=one&enc=e2ee1` };
  let lane;
  function Probe() {
    lane = useStudioMediaUrls(api, true);
    return null;
  }
  await act(async () => view.root.render(React.createElement(Probe)));
  assert.equal(lane.laneReady, false);
  assert.equal(lane.assetUrl('a', 'original'), '');

  reachable = true;
  await act(async () => markRemoteLegLost(false));
  assert.equal(lane.laneReady, true);
  assert.equal(lane.assetUrl('a', 'original'), api.mediaUrl('a', 'original'));
});
