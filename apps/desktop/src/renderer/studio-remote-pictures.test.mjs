// Studio's pictures on a paired device across a lost link: what failed for want of the PC is asked again once, when it can be
// reached, and what cannot be shown keeps its icon.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';

import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const { window } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { pretendToBeVisual: true },
  expose: [
    'navigator',
    'Element',
    'HTMLElement',
    'HTMLInputElement',
    'HTMLTextAreaElement',
    'HTMLVideoElement',
    'Image',
  ],
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.mixdogRemoteServer = 'https://mixdog.test';

const { StudioPane } = await import('./StudioView.tsx');
const { StudioDetailFilm } = await import('./studio-detail-stage.tsx');
const { markRemoteLegLost, remoteConnectionInterruptedError, setRemoteConnectionState } = await import(
  './remote-connection-state.ts'
);

const asset = {
  id: 'work',
  kind: 'image',
  lane: 'gemini',
  model: 'image-model',
  prompt: 'work',
  options: { aspectRatio: '1:1' },
  mime: 'image/png',
  bytes: 10,
  createdAt: 1,
};
const THUMB = 'data:image/png;base64,dGh1bWI=';

/** The Studio pane of a phone: `read` answers a thumbnail read, `mediaUrl` a lane address. */
async function openStudio(t, { read, mediaUrl }) {
  setRemoteConnectionState('connected');
  const reads = [];
  const api = {
    mediaUrl,
    invokeCapability: async ({ capability, args = [] }) => {
      let value = null;
      if (capability === 'listMediaLanes') value = [];
      if (capability === 'listMediaAssets') {
        const rows = args[0].kind === 'image' ? [asset] : [];
        value = { assets: rows, total: rows.length };
      }
      if (capability === 'readMediaAsset') {
        reads.push(args[0]);
        value = await read();
      }
      return { value, snapshot: null };
    },
  };
  const referenceStore = { read: async () => [], write: async () => {}, remove: async () => {} };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () => root.render(React.createElement(StudioPane, { api, referenceStore })));
  const tile = () => host.querySelector('[data-studio-asset-id="work"]');
  const settle = (ready, what) => act(async () => waitFor(ready, what));
  return {
    reads,
    settle,
    glyph: () => tile()?.querySelector('.studio-tile-glyph'),
    image: () => tile()?.querySelector('img'),
  };
}

test('a thumbnail read lost with the link comes back when the same session goes on', async (t) => {
  let linked = false;
  const studio = await openStudio(t, {
    mediaUrl: () => '',
    read: async () => {
      if (!linked) throw remoteConnectionInterruptedError();
      return { base64: 'dGh1bWI=', mime: 'image/png', variant: 'thumb' };
    },
  });
  await act(async () => markRemoteLegLost(true));
  await studio.settle(() => studio.glyph(), 'the icon of a picture that cannot be read');
  assert.equal(studio.reads.length, 1, 'a failed read is not repeated while the link is down');

  linked = true;
  await act(async () => markRemoteLegLost(false));
  await studio.settle(() => studio.image()?.getAttribute('src') === THUMB, 'the picture after the link is back');
  assert.equal(studio.reads.length, 2, 'it is asked for once more');
  await act(async () => studio.image().dispatchEvent(new window.Event('load')));
  await act(async () => markRemoteLegLost(true));
  await act(async () => markRemoteLegLost(false));
  assert.equal(studio.reads.length, 2, 'a picture that is shown is not read again');
});

test('a thumbnail read that ran out while the page was frozen is asked again when the page is shown', async (t) => {
  let awake = false;
  const studio = await openStudio(t, {
    mediaUrl: () => '',
    read: async () => {
      if (!awake) throw new Error('thumbnail hydration timed out');
      return { base64: 'dGh1bWI=', mime: 'image/png', variant: 'thumb' };
    },
  });
  await studio.settle(() => studio.glyph(), 'the icon after the read ran out');
  awake = true;
  await act(async () => document.dispatchEvent(new window.Event('visibilitychange')));
  await studio.settle(() => studio.image()?.getAttribute('src') === THUMB, 'the picture once the page is shown');
});

test('showing the page again leaves a thumbnail read under way alone', async (t) => {
  let finish;
  const studio = await openStudio(t, {
    mediaUrl: () => '',
    read: () =>
      new Promise((resolve) => {
        finish ??= () => resolve({ base64: 'dGh1bWI=', mime: 'image/png', variant: 'thumb' });
      }),
  });
  await studio.settle(() => studio.reads.length === 1, 'the read under way');
  await act(async () => document.dispatchEvent(new window.Event('visibilitychange')));
  assert.equal(studio.reads.length, 1, 'it is not asked for a second time');
  await act(async () => finish());
  await studio.settle(() => studio.image()?.getAttribute('src') === THUMB, 'the picture of the first read');
});

test('a lane address that failed once is shown when the lane answers again', async (t) => {
  const realFetch = globalThis.fetch;
  let answer;
  globalThis.fetch = () =>
    new Promise((resolve) => {
      answer = () => resolve({ ok: true });
    });
  t.after(() => {
    globalThis.fetch = realFetch;
  });
  const studio = await openStudio(t, {
    mediaUrl: (id) => `https://mixdog.test/media/${id}`,
    read: () => new Promise(() => {}),
  });
  await act(async () => answer());
  await studio.settle(() => studio.image(), 'the lane address');
  const failed = studio.image();
  await act(async () => failed.dispatchEvent(new window.Event('error')));
  assert.equal(studio.image(), null, 'the address is withdrawn while the lane is asked');
  await act(async () => answer());
  await studio.settle(() => studio.image() && studio.image() !== failed, 'the same address, tried again');
  assert.equal(studio.image().getAttribute('src'), 'https://mixdog.test/media/work');
  assert.equal(studio.glyph(), null);
});

test('the strip under a work shows an icon for a picture it does not have or cannot load', async (t) => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const draw = (src) =>
    act(async () =>
      root.render(
        React.createElement(StudioDetailFilm, { asset, assets: [asset], thumbUrl: () => src, onSelect: () => {} })
      )
    );
  const thumb = () => host.querySelector('.studio-detail-film-thumb');
  await draw('');
  assert.ok(thumb().querySelector('svg'), 'no picture yet: its icon, not an empty box');
  await draw('https://mixdog.test/media/work');
  await act(async () => thumb().querySelector('img').dispatchEvent(new window.Event('error')));
  assert.equal(thumb().querySelector('img'), null);
  assert.ok(thumb().querySelector('svg'));
  await draw('');
  await draw('https://mixdog.test/media/work');
  assert.ok(thumb().querySelector('img'), 'the address handed back is tried again');
});

test('a phone tile drawn well over its thumbnail takes the larger picture once it is in sight', async (t) => {
  const { StudioThumbnail } = await import('./studio-thumbnail.tsx');
  const sights = [];
  const RealObserver = globalThis.IntersectionObserver;
  globalThis.IntersectionObserver = class {
    constructor(seen) {
      this.seen = seen;
      sights.push(this);
    }
    observe() {}
    disconnect() {}
  };
  Object.defineProperty(window, 'devicePixelRatio', { configurable: true, value: 2.6 });
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    globalThis.IntersectionObserver = RealObserver;
    Object.defineProperty(window, 'devicePixelRatio', { configurable: true, value: 1 });
  });
  let reads = 0;
  const draw = async (width) => {
    await act(async () =>
      root.render(
        React.createElement(StudioThumbnail, {
          kind: 'image',
          src: THUMB,
          width,
          readSharp: async () => {
            reads += 1;
            return 'https://mixdog.test/media/work/display';
          },
          onLoad() {},
          onError() {},
          onStall() {},
        })
      )
    );
    const image = host.querySelector('img');
    Object.defineProperty(image, 'naturalWidth', { configurable: true, value: 512 });
    await act(async () => image.dispatchEvent(new window.Event('load')));
  };
  await draw(180);
  assert.equal(sights.length, 0, 'a tile its thumbnail covers asks for nothing more');
  await draw(366);
  assert.equal(reads, 0, 'nothing is read out of sight');
  await act(async () => sights.at(-1).seen([{ isIntersecting: true }]));
  assert.equal(reads, 1);
  assert.equal(
    host.querySelector('.studio-thumbnail-sharp').getAttribute('src'),
    'https://mixdog.test/media/work/display'
  );
});
