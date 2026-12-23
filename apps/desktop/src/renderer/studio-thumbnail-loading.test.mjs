import { renderCount, resetRenderCount } from './test-support/react-render-count.mjs';
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['navigator'],
  actEnvironment: false,
});
for (const key of [
  'Element',
  'HTMLElement',
  'HTMLInputElement',
  'HTMLTextAreaElement',
  'HTMLSelectElement',
  'HTMLVideoElement',
  'Image',
  'FileReader',
]) {
  globalThis[key] = dom.window[key];
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
// These tests describe the desktop window, which persists its Studio draft in
// localStorage; an https page is a remote surface that keeps it in memory only.
const browserWindow = globalThis.window;
globalThis.window = new Proxy(browserWindow, {
  get(target, key) {
    if (key === 'location') return { pathname: '/', protocol: 'file:', origin: 'null' };
    const value = Reflect.get(target, key);
    return typeof value === 'function' ? value.bind(target) : value;
  },
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
globalThis.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
dom.window.HTMLElement.prototype.attachEvent = () => {};
dom.window.HTMLElement.prototype.detachEvent = () => {};

const { StudioPane } = await import('./StudioView.tsx');
const { STUDIO_THUMBNAIL_TIMEOUT_MS, runStudioThumbnailTask } = await import('./studio-thumbnail-task.ts');
const payload = { base64: 'dGh1bWI=', mime: 'image/png', variant: 'thumb' };
const assets = ['first', 'second'].map((id, index) => ({
  id,
  kind: 'image',
  lane: 'gemini',
  model: 'image-model',
  prompt: id,
  options: { aspectRatio: '1:1' },
  mime: 'image/png',
  bytes: 10,
  createdAt: 2 - index,
}));

for (const failure of ['rejected read', 'empty read', 'stalled read', 'failed decode', 'stalled decode']) {
  test(`Studio ends loading after ${failure} and loads the next thumbnail`, async () => {
    window.localStorage.clear();
    const originalTimeout = globalThis.setTimeout;
    const originalDecode = globalThis.createImageBitmap;
    // Exercise the production timeout path without waiting fifteen seconds.
    globalThis.setTimeout = (callback, delay, ...args) =>
      originalTimeout(callback, delay === STUDIO_THUMBNAIL_TIMEOUT_MS ? 20 : delay, ...args);
    globalThis.createImageBitmap = () =>
      failure === 'failed decode' ? Promise.reject(new Error('undecodable')) : new Promise(() => {});
    let finishRead;
    const reads = [];
    const api = {
      mediaUrl: (id) => `https://mixdog.test/media/${id}`,
      invokeCapability: async ({ capability, args = [] }) => {
        let value = null;
        if (capability === 'listMediaLanes') value = [];
        if (capability === 'listMediaAssets') {
          const rows = args[0].kind === 'image' ? assets : [];
          value = { assets: rows, total: rows.length };
        }
        if (capability === 'readMediaAsset') {
          reads.push(args[0]);
          if (args[0] === 'second') value = payload;
          else if (failure === 'rejected read') throw new Error('read failed');
          else if (failure === 'stalled read') {
            value = await new Promise((resolve) => {
              finishRead = resolve;
            });
          } else if (failure.includes('decode')) value = { ...payload, variant: 'original' };
        }
        return { value, snapshot: null };
      },
    };
    const host = document.createElement('main');
    document.body.append(host);
    const root = createRoot(host);
    try {
      await act(async () => {
        root.render(React.createElement(StudioPane, { api }));
      });
      await act(async () => {
        await new Promise((resolve) => originalTimeout(resolve, 60));
      });
      const first = host.querySelector('[data-studio-asset-id="first"]');
      const second = host.querySelector('[data-studio-asset-id="second"]');
      assert.ok(first);
      assert.equal(first.querySelector('.studio-thumbnail-loading'), null);
      assert.ok(first.querySelector('.studio-tile-glyph'));
      assert.equal(second.querySelector('img')?.getAttribute('src'), 'data:image/png;base64,dGh1bWI=');
      await act(async () => {
        second.querySelector('img').dispatchEvent(new window.Event('load'));
      });
      assert.equal(second.querySelector('.studio-thumbnail-loading'), null);
      assert.deepEqual(reads, ['first', 'second']);
      if (finishRead) {
        await act(async () => {
          finishRead(payload);
        });
        assert.ok(first.querySelector('.studio-tile-glyph'), 'late results must not revive expired work');
      }
    } finally {
      await act(async () => root.unmount());
      host.remove();
      globalThis.setTimeout = originalTimeout;
      globalThis.createImageBitmap = originalDecode;
    }
  });
}

test('an original shrunk to a tile is decoded from its bytes and let go, never through an image element', async () => {
  window.localStorage.clear();
  const canvas = dom.window.HTMLCanvasElement.prototype;
  const { getContext, toDataURL } = canvas;
  const { createImageBitmap: originalDecode, Image: OriginalImage } = globalThis;
  const addresses = [];
  const decoded = [];
  let closed = 0;
  canvas.getContext = () => ({ drawImage() {} });
  canvas.toDataURL = () => 'data:image/jpeg;base64,c21hbGw=';
  globalThis.Image = class {
    set src(value) {
      addresses.push(value);
    }
  };
  globalThis.createImageBitmap = async (file) => {
    decoded.push([file.type, file.size]);
    return {
      width: 4_000,
      height: 2_000,
      close: () => {
        closed += 1;
      },
    };
  };
  const api = {
    mediaUrl: (id) => `https://mixdog.test/media/${id}`,
    invokeCapability: async ({ capability, args = [] }) => {
      let value = null;
      if (capability === 'listMediaLanes') value = [];
      if (capability === 'listMediaAssets') {
        const rows = args[0].kind === 'image' ? [assets[0]] : [];
        value = { assets: rows, total: rows.length };
      }
      if (capability === 'readMediaAsset') value = { ...payload, variant: 'original' };
      return { value, snapshot: null };
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(StudioPane, { api })));
    await waitFor(() => decoded.length + addresses.length > 0);
    assert.deepEqual(addresses, []);
    assert.deepEqual(decoded, [['image/png', 5]]);
    const tile = () => host.querySelector('[data-studio-asset-id="first"] img')?.getAttribute('src');
    await waitFor(() => tile() === 'data:image/jpeg;base64,c21hbGw=');
    assert.equal(closed, 1);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    Object.assign(canvas, { getContext, toDataURL });
    globalThis.createImageBitmap = originalDecode;
    globalThis.Image = OriginalImage;
  }
});

test('a Studio kept behind another tab draws no tile again, and takes the current props as it is shown', async () => {
  window.localStorage.clear();
  const { ReadyStudioPane } = await import('./app-shell-components.tsx');
  const { publishSessionRailSlot } = await import('./session-rail-layout.ts');
  const { studioViewModule } = await import('./studio-loader.ts');
  await studioViewModule.load();
  const api = {
    mediaUrl: (id) => `https://mixdog.test/media/${id}`,
    invokeCapability: async ({ capability, args = [] }) => {
      let value = null;
      if (capability === 'listMediaLanes') value = [];
      if (capability === 'listMediaAssets') {
        const rows = args[0].kind === 'image' ? assets : [];
        value = { assets: rows, total: rows.length };
      }
      if (capability === 'readMediaAsset') value = payload;
      return { value, snapshot: null };
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const toggled = [];
  /** One render of the app around the pane: every callback is a new one, as the app's own are. */
  const draw = (active, name) =>
    act(async () =>
      root.render(
        React.createElement(ReadyStudioPane, {
          api,
          active,
          tabKey: 'studio:a',
          paneLeafId: 'main',
          sidebarOpen: name === 'shown',
          onToggleSidebar: () => toggled.push(name),
        })
      )
    );
  try {
    await draw(true, 'first');
    await waitFor(() => host.querySelectorAll('[data-studio-asset-id] img').length === 2);
    await draw(false, 'left');
    resetRenderCount();
    await draw(false, 'navigation 1');
    await draw(false, 'navigation 2');
    // The pane's session panel moves to the conversation shown there.
    await act(async () =>
      publishSessionRailSlot('main', { element: document.createElement('div'), sessionId: 'shown there', draftId: '' })
    );
    assert.deepEqual(renderCount().names, {});
    await draw(true, 'shown');
    assert.ok(renderCount().names.StudioAssetTile > 0);
    const toggle = host.querySelector('.studio-header button');
    assert.equal(toggle.getAttribute('aria-expanded'), 'true');
    await act(async () => toggle.click());
    assert.deepEqual(toggled, ['shown']);
  } finally {
    publishSessionRailSlot('main', null);
    await act(async () => root.unmount());
    host.remove();
  }
});

test('thumbnail hydration cancels active work on unmount and skips already-cancelled work', async () => {
  const parent = new AbortController();
  let signal;
  const request = runStudioThumbnailTask(async (current) => {
    signal = current;
    await new Promise(() => {});
  }, parent.signal);
  parent.abort();
  await assert.rejects(request, /cancelled/);
  assert.equal(signal.aborted, true);
  let started = false;
  await assert.rejects(
    runStudioThumbnailTask(async () => {
      started = true;
    }, parent.signal),
    /cancelled/
  );
  assert.equal(started, false);
});

for (const interruption of ['direct load', 'deactivation', 'unmount']) {
  test(`late Studio thumbnail fallback is ignored after ${interruption}`, async () => {
    window.localStorage.clear();
    window.localStorage.setItem('mixdog.studio-draft.v1', JSON.stringify({ kind: 'video' }));
    let finishRead;
    const cached = [];
    const api = {
      mediaUrl: (id) => `https://mixdog.test/media/${id}`,
      invokeCapability: async ({ capability, args = [] }) => {
        let value = null;
        if (capability === 'listMediaLanes') value = [];
        if (capability === 'listMediaAssets') {
          const rows = args[0].kind === 'video' ? [{ ...assets[0], kind: 'video', mime: 'video/mp4' }] : [];
          value = { assets: rows, total: rows.length };
        }
        if (capability === 'readMediaAsset') {
          value = await new Promise((resolve) => {
            finishRead = resolve;
          });
        }
        if (capability === 'cacheMediaThumbnail') cached.push(args);
        return { value, snapshot: null };
      },
    };
    const referenceStore = { read: async () => [], write: async () => {}, remove: async () => {} };
    const host = document.createElement('main');
    document.body.append(host);
    const root = createRoot(host);
    let mounted = true;
    try {
      await act(async () => root.render(React.createElement(StudioPane, { api, referenceStore })));
      const image = host.querySelector('[data-studio-asset-id="first"] img');
      assert.equal(image?.getAttribute('src'), 'https://mixdog.test/media/first');
      // Video tiles retain their direct URL while the 120ms stall timer starts fallback.
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 150));
      });
      assert.equal(typeof finishRead, 'function');
      await act(async () => {
        if (interruption === 'direct load') image.dispatchEvent(new window.Event('load'));
        else if (interruption === 'deactivation') {
          root.render(React.createElement(StudioPane, { api, referenceStore, active: false }));
        } else {
          root.unmount();
          mounted = false;
        }
      });
      await act(async () => finishRead(payload));
      assert.deepEqual(cached, [], 'discarded fallback results must not be persisted');
      if (mounted) {
        assert.equal(
          host.querySelector('[data-studio-asset-id="first"] img')?.getAttribute('src'),
          'https://mixdog.test/media/first'
        );
      } else {
        assert.equal(host.childElementCount, 0);
      }
    } finally {
      if (mounted) await act(async () => root.unmount());
      host.remove();
    }
  });
}

test('a video without a core-built poster captures its tile poster and length from the media URL, never RPC original', async () => {
  window.localStorage.clear();
  window.localStorage.setItem('mixdog.studio-draft.v1', JSON.stringify({ kind: 'video' }));
  const reads = [];
  const cached = [];
  const captured = [];
  const videoAsset = {
    id: 'clip-2k-upscale',
    kind: 'video',
    lane: 'dreamina',
    model: 'edit:upscale',
    prompt: 'Upscaled clip',
    options: { aspectRatio: '16:9', resolution: '2K' },
    mime: 'video/mp4',
    bytes: 32_000_000,
    createdAt: 10,
  };
  const api = {
    mediaUrl: (id, variant) => `mixdog-media://asset/${id}?variant=${variant}`,
    invokeCapability: async ({ capability, args = [] }) => {
      let value = null;
      if (capability === 'listMediaLanes') value = [];
      if (capability === 'listMediaAssets') {
        const rows = args[0].kind === 'video' ? [videoAsset] : [];
        value = { assets: rows, total: rows.length };
      }
      if (capability === 'readMediaAsset') {
        reads.push(args);
        const options = args[1] ?? {};
        if (options.allowOriginal || options.variant === 'original') {
          throw new Error('Max payload size exceeded');
        }
        value = { id: args[0], variant: 'thumb', available: false, path: '', base64: '' };
      }
      if (capability === 'cacheMediaThumbnail') {
        cached.push(args);
        value = { id: args[0], available: true };
      }
      return { value, snapshot: null };
    },
  };
  const referenceStore = { read: async () => [], write: async () => {}, remove: async () => {} };
  const captureVideoPoster = async (sourceUrl, _maxEdge, signal) => {
    captured.push({ sourceUrl, aborted: Boolean(signal?.aborted) });
    return { url: 'data:image/jpeg;base64,cG9zdGVy', duration: 10 };
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  // A slow render must not let the tile's 120ms stall timer start the fallback before the 404 does.
  const browserSetTimeout = browserWindow.setTimeout;
  browserWindow.setTimeout = (callback, delay, ...args) =>
    delay === 120 ? 0 : browserSetTimeout.call(browserWindow, callback, delay, ...args);
  try {
    await act(async () => {
      root.render(React.createElement(StudioPane, { api, referenceStore, captureVideoPoster }));
    });
    const tile = () => host.querySelector('[data-studio-asset-id="clip-2k-upscale"]');
    const initialImage = tile()?.querySelector('img');
    assert.equal(initialImage?.getAttribute('src'), 'mixdog-media://asset/clip-2k-upscale?variant=thumb');
    assert.deepEqual(reads, [], 'the direct thumb URL is tried first');
    // Core has no cached poster on disk, so the direct thumb URL returns 404.
    await act(async () => {
      initialImage.dispatchEvent(new window.Event('error'));
    });
    await waitFor(
      () => tile()?.querySelector('img')?.getAttribute('src') === 'data:image/jpeg;base64,cG9zdGVy' && cached.length > 0
    );
    assert.equal(reads.length, 1);
    assert.equal(reads[0][0], 'clip-2k-upscale');
    assert.notEqual(reads[0][1]?.allowOriginal, true, 'video tile fallback must never request original bytes over RPC');
    assert.deepEqual(captured, [
      { sourceUrl: 'mixdog-media://asset/clip-2k-upscale?variant=original', aborted: false },
    ]);
    assert.equal(tile()?.querySelector('img')?.getAttribute('src'), 'data:image/jpeg;base64,cG9zdGVy');
    assert.equal(tile()?.querySelector('.studio-tile-badge')?.textContent, '10s');
    assert.deepEqual(cached, [['clip-2k-upscale', { mime: 'image/jpeg', base64: 'cG9zdGVy', durationSeconds: 10 }]]);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    browserWindow.setTimeout = browserSetTimeout;
  }
});

test('posterFromVideo aborts cleanly and releases its video element when cancelled', async () => {
  const { posterFromVideo } = await import('./studio-media-decode.ts');
  const controller = new AbortController();
  let createdVideo = null;
  let loadCount = 0;
  const originalCreate = document.createElement.bind(document);
  document.createElement = (tag, options) => {
    const element = originalCreate(tag, options);
    if (String(tag).toLowerCase() === 'video') {
      createdVideo = element;
      element.load = () => {
        loadCount += 1;
      };
    }
    return element;
  };
  try {
    const pending = posterFromVideo('mixdog-media://asset/clip-1?variant=original', 420, controller.signal);
    assert.ok(createdVideo);
    assert.equal(createdVideo.crossOrigin, 'anonymous');
    controller.abort();
    await assert.rejects(pending, /cancelled/);
    assert.equal(createdVideo.getAttribute('src'), null);
    assert.equal(createdVideo.onerror, null);
    assert.equal(createdVideo.onloadeddata, null);
    assert.equal(createdVideo.onseeked, null);
    assert.equal(loadCount, 1);
  } finally {
    document.createElement = originalCreate;
  }
});
