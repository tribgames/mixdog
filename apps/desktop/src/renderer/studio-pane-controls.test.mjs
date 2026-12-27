import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'HTMLButtonElement', 'CustomEvent'],
  actEnvironment: false,
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const { DESKTOP_TOAST_EVENT } = await import('./desktop-toasts.tsx');
const { StudioBoardPicker } = await import('./studio-board-components.tsx');
const { StudioSelectionBar } = await import('./studio-cleanup.tsx');
const { StudioDetailStage } = await import('./studio-detail-stage.tsx');
const { useStudioMediaUrls } = await import('./studio-media-urls.ts');
const { justifiedRows, STUDIO_GRID_GAP, studioGridColumns, studioTargetRowHeight } = await import(
  './studio-gallery-layout.ts'
);
const { groupStudioGalleryAssets } = await import('./studio-pane-layout.ts');
const { createStudioMediaActions } = await import('./studio-pane-media-actions.ts');
const { StudioPaneOverlays } = await import('./studio-pane-overlays.tsx');
const { useStudioSelectedPreview } = await import('./studio-pane-preview.ts');
const { useStudioPaneStrip } = await import('./studio-pane-strip.tsx');
const { StudioStripTools } = await import('./studio-strip-tools.tsx');

const dispatchEscape = (target) => {
  const event = new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
  target.dispatchEvent(event);
  return event;
};

test('StudioSelectionBar Escape exits only when its Studio pane owns focus', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const otherButton = document.createElement('button');
  otherButton.textContent = 'Other pane';
  document.body.append(otherButton);
  const root = createRoot(host);

  let exits = 0;
  const renderBar = ({ cellFocused = false, surfaceActive = true, ownsPage = undefined } = {}) =>
    act(async () => {
      root.render(
        React.createElement(
          'div',
          { className: cellFocused ? 'pane-cell is-focused' : 'pane-cell' },
          React.createElement(
            'div',
            {
              className: 'studio-root',
              'data-surface-active': surfaceActive ? 'true' : 'false',
              inert: surfaceActive ? undefined : true,
            },
            React.createElement('button', { type: 'button', className: 'studio-tile-check' }, 'Tile'),
            React.createElement(StudioSelectionBar, {
              boards: [],
              selectedCount: 1,
              visibleCount: 2,
              ownsPage,
              onSelectAll: () => {},
              onMoveToBoard: () => {},
              onDownload: () => {},
              onDelete: () => {},
              onExit: () => {
                exits += 1;
              },
            })
          )
        )
      );
    });

  try {
    // Unfocused split pane ignores page-level and other-pane Escape.
    await renderBar({ cellFocused: false });
    await act(async () => {
      const bodyEvent = dispatchEscape(document.body);
      const otherEvent = dispatchEscape(otherButton);
      assert.equal(bodyEvent.defaultPrevented, false);
      assert.equal(otherEvent.defaultPrevented, false);
    });
    assert.equal(exits, 0, 'unfocused pane selection bar must ignore Escape');

    // Explicit ownsPage=false also ignores page-level Escape even in a focused cell.
    await renderBar({ cellFocused: true, ownsPage: false });
    await act(async () => {
      dispatchEscape(document.body);
    });
    assert.equal(exits, 0, 'ownsPage=false ignores page-level Escape');

    // Inactive tab ignores page-level Escape.
    await renderBar({ cellFocused: true, surfaceActive: false });
    await act(async () => {
      dispatchEscape(document.body);
    });
    assert.equal(exits, 0, 'inactive Studio tab ignores Escape');

    // Focused active pane handles page-level Escape and in-pane Escape, but not another pane's element.
    await renderBar({ cellFocused: true, surfaceActive: true });
    await act(async () => {
      dispatchEscape(otherButton);
    });
    assert.equal(exits, 0, 'focus inside another pane does not trigger this selection bar');

    await act(async () => {
      const event = dispatchEscape(document.body);
      assert.equal(event.defaultPrevented, true);
    });
    assert.equal(exits, 1, 'focused pane exits selection on page-level Escape');

    await act(async () => {
      dispatchEscape(host.querySelector('.studio-tile-check'));
    });
    assert.equal(exits, 2, 'focus inside the Studio pane exits selection on Escape');
  } finally {
    await act(async () => root.unmount());
    host.remove();
    otherButton.remove();
  }
});

test('copyPrompt marks Copied only when clipboard write succeeds and shows an error toast on failure', async () => {
  const originalClipboard = Object.getOwnPropertyDescriptor(window.navigator, 'clipboard');
  const toasts = [];
  const onToast = (event) => toasts.push(event.detail);
  window.addEventListener(DESKTOP_TOAST_EVENT, onToast);

  const asset = {
    id: 'asset-1',
    kind: 'image',
    lane: 'gemini',
    model: 'imagen',
    prompt: 'A brass compass on parchment',
    mime: 'image/png',
    bytes: 100,
    createdAt: 1,
  };
  const copiedStates = [];
  const actions = createStudioMediaActions({
    api: undefined,
    assetUrl: () => '',
    setCopiedAssetId: (value) => copiedStates.push(value),
    setError: () => {},
    setHoverId: () => {},
  });

  try {
    // 1. Missing clipboard API: must NOT mark Copied, must tell the user it failed.
    Object.defineProperty(window.navigator, 'clipboard', { configurable: true, value: undefined });
    await actions.copyPrompt(asset);
    assert.equal(copiedStates.includes(asset.id), false, 'missing clipboard must not set Copied');
    assert.equal(toasts.at(-1)?.tone, 'error');
    assert.equal(toasts.at(-1)?.text, "Couldn't copy prompt.");

    // 2. Rejected clipboard write: must NOT mark Copied, must tell the user it failed.
    copiedStates.length = 0;
    toasts.length = 0;
    Object.defineProperty(window.navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async () => Promise.reject(new Error('denied')) },
    });
    await actions.copyPrompt(asset);
    assert.equal(copiedStates.includes(asset.id), false, 'rejected clipboard write must not set Copied');
    assert.equal(toasts.at(-1)?.tone, 'error');
    assert.equal(toasts.at(-1)?.text, "Couldn't copy prompt.");

    // 3. Successful clipboard write: sets Copied and emits no error toast.
    copiedStates.length = 0;
    toasts.length = 0;
    const written = [];
    Object.defineProperty(window.navigator, 'clipboard', {
      configurable: true,
      value: {
        writeText: async (text) => {
          written.push(text);
        },
      },
    });
    await actions.copyPrompt(asset);
    assert.deepEqual(written, ['A brass compass on parchment']);
    assert.deepEqual(copiedStates, [asset.id]);
    assert.equal(toasts.length, 0);
  } finally {
    actions.dispose();
    window.removeEventListener(DESKTOP_TOAST_EVENT, onToast);
    if (originalClipboard) Object.defineProperty(window.navigator, 'clipboard', originalClipboard);
    else delete window.navigator.clipboard;
  }
});

test('copyPrompt scopes copied state to the copied asset and cancels stale clear timers', async (t) => {
  const originalClipboard = Object.getOwnPropertyDescriptor(window.navigator, 'clipboard');
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const assetA = {
    id: 'asset-a',
    kind: 'image',
    lane: 'gemini',
    model: 'imagen',
    prompt: 'Prompt A',
    mime: 'image/png',
    bytes: 100,
    createdAt: 2,
  };
  const assetB = { ...assetA, id: 'asset-b', prompt: 'Prompt B', createdAt: 1 };

  let copiedAssetId = '';
  const setCopiedAssetId = (next) => {
    copiedAssetId = typeof next === 'function' ? next(copiedAssetId) : next;
  };
  const actions = createStudioMediaActions({
    api: undefined,
    assetUrl: () => '',
    setCopiedAssetId,
    setError: () => {},
    setHoverId: () => {},
  });

  try {
    Object.defineProperty(window.navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async () => {} },
    });

    await actions.copyPrompt(assetA);
    assert.equal(copiedAssetId, 'asset-a', 'asset A is marked copied');
    assert.equal(copiedAssetId === assetB.id, false, 'switching to asset B does not show Copied');

    // Copy asset B before asset A's 1.5s timer expires.
    t.mock.timers.tick(800);
    await actions.copyPrompt(assetB);
    assert.equal(copiedAssetId, 'asset-b', 'asset B is now marked copied');

    // Passing asset A's original 1.5s deadline must not clear asset B's Copied state.
    t.mock.timers.tick(800);
    assert.equal(copiedAssetId, 'asset-b', 'stale timer from asset A does not clear asset B');

    // Asset B's own 1.5s timer clears it.
    t.mock.timers.tick(700);
    assert.equal(copiedAssetId, '', 'copied state clears after asset B timer finishes');
  } finally {
    actions.dispose();
    if (originalClipboard) Object.defineProperty(window.navigator, 'clipboard', originalClipboard);
    else delete window.navigator.clipboard;
  }
});

test('copyPrompt clears its copied reset timer when Studio unmounts and ignores late clipboard writes', async (t) => {
  const originalClipboard = Object.getOwnPropertyDescriptor(window.navigator, 'clipboard');
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const asset = {
    id: 'asset-unmount',
    kind: 'image',
    lane: 'gemini',
    model: 'imagen',
    prompt: 'Unmount prompt',
    mime: 'image/png',
    bytes: 100,
    createdAt: 1,
  };
  const overlayProps = (copyPrompt) => ({
    active: true,
    assetUrl: () => '',
    connectorLane: null,
    copiedAssetId: '',
    copyPrompt,
    dreaminaCreditLimit: null,
    editAsset: async () => {},
    editCreditLimit: null,
    editEngine: null,
    editEngines: [],
    editImage: async () => {},
    focused: true,
    localTransport: true,
    makeVideo: async () => {},
    makeVideoState: () => ({ enabled: false, reason: '' }),
    markUrlBroken: () => {},
    mediaForeground: true,
    modelLabelOf: () => '',
    nextAsset: null,
    openAsset: async () => {},
    openAssetFolder: async () => {},
    painting: null,
    paintingPreview: { url: '', failed: false },
    paintingUrl: '',
    preview: { assetId: '', url: '', failed: false },
    previousAsset: null,
    promptOpen: false,
    referenceActionState: () => ({ enabled: false, reason: '' }),
    regenerate: async () => {},
    remove: () => {},
    reusePrompt: async () => {},
    saveAsset: async () => {},
    selected: null,
    selectedLane: null,
    setEditEnginePick: () => {},
    setPainting: () => {},
    setSelected: () => {},
    takeAsReference: async () => {},
    thumbs: {},
    togglePrompt: () => {},
    visibleAssets: [],
    voiceLabelOf: () => '',
  });

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    // 1. Timer already scheduled when Studio unmounts: must not fire after unmount.
    Object.defineProperty(window.navigator, 'clipboard', {
      configurable: true,
      value: { writeText: async () => {} },
    });
    const setterCalls = [];
    const actions = createStudioMediaActions({
      api: undefined,
      assetUrl: () => '',
      setCopiedAssetId: (value) => setterCalls.push(value),
      setError: () => {},
      setHoverId: () => {},
    });
    await act(async () => {
      root.render(React.createElement(StudioPaneOverlays, overlayProps(actions.copyPrompt)));
    });
    await actions.copyPrompt(asset);
    assert.deepEqual(setterCalls, ['asset-unmount']);

    await act(async () => root.unmount());
    t.mock.timers.tick(2_000);
    assert.deepEqual(setterCalls, ['asset-unmount'], 'unmounting Studio cancels the 1.5s copied reset timer');

    // 2. Unmount while clipboard write is still pending: late resolution must not set state or schedule a timer.
    let resolveWrite = () => {};
    Object.defineProperty(window.navigator, 'clipboard', {
      configurable: true,
      value: {
        writeText: () =>
          new Promise((resolve) => {
            resolveWrite = resolve;
          }),
      },
    });
    const lateCalls = [];
    const lateActions = createStudioMediaActions({
      api: undefined,
      assetUrl: () => '',
      setCopiedAssetId: (value) => lateCalls.push(value),
      setError: () => {},
      setHoverId: () => {},
    });
    const root2 = createRoot(host);
    await act(async () => {
      root2.render(React.createElement(StudioPaneOverlays, overlayProps(lateActions.copyPrompt)));
    });
    const pendingCopy = lateActions.copyPrompt(asset);
    await act(async () => root2.unmount());
    resolveWrite();
    await pendingCopy;
    t.mock.timers.tick(2_000);
    assert.deepEqual(lateCalls, [], 'clipboard write resolving after unmount does not update state or schedule timers');
  } finally {
    host.remove();
    if (originalClipboard) Object.defineProperty(window.navigator, 'clipboard', originalClipboard);
    else delete window.navigator.clipboard;
  }
});

test('groupStudioGalleryAssets groups works older than a week by calendar month', () => {
  const now = new Date(2026, 11, 20, 14, 0, 0).getTime(); // 2026-12-20 local
  const at = (year, month, day, hour = 12) => new Date(year, month - 1, day, hour, 0, 0).getTime();
  const make = (id, createdAt) => ({
    id,
    kind: 'image',
    lane: 'gemini',
    model: 'imagen',
    prompt: id,
    mime: 'image/png',
    bytes: 10,
    createdAt,
  });

  const works = [
    make('today-1', at(2026, 12, 20, 9)),
    make('yesterday-1', at(2026, 12, 19, 18)),
    make('week-1', at(2026, 12, 15, 10)),
    make('dec-older', at(2026, 12, 10, 10)),
    make('nov-late', at(2026, 11, 28, 10)),
    make('nov-early', at(2026, 11, 2, 10)),
    make('oct-1', at(2026, 10, 15, 10)),
    make('prev-year', at(2025, 12, 5, 10)),
  ];

  const grouped = groupStudioGalleryAssets(works, now, 'en');
  assert.deepEqual(
    grouped.map((group) => [group.id, group.label, group.assets.map((entry) => entry.id)]),
    [
      ['today', 'Today', ['today-1']],
      ['yesterday', 'Yesterday', ['yesterday-1']],
      ['week', 'This week', ['week-1']],
      ['month-2026-12', 'December 2026', ['dec-older']],
      ['month-2026-11', 'November 2026', ['nov-late', 'nov-early']],
      ['month-2026-10', 'October 2026', ['oct-1']],
      ['month-2025-12', 'December 2025', ['prev-year']],
    ]
  );

  // Month labels respect the active locale.
  const koGrouped = groupStudioGalleryAssets([make('nov-ko', at(2026, 11, 10))], now, 'ko');
  assert.equal(koGrouped.length, 1);
  assert.equal(koGrouped[0].id, 'month-2026-11');
  assert.equal(
    koGrouped[0].label,
    new Intl.DateTimeFormat('ko', { year: 'numeric', month: 'long' }).format(new Date(2026, 10, 1))
  );
});

test('desktop video Download fetches the media protocol URL and never pulls original clips over readMediaAsset', async () => {
  const originalFetch = globalThis.fetch;
  const originalCreateObjectURL = URL.createObjectURL;
  const originalRevokeObjectURL = URL.revokeObjectURL;
  const originalClick = window.HTMLAnchorElement.prototype.click;

  const videoAsset = {
    id: '550e8400-e29b-41d4-a716-446655440001',
    kind: 'video',
    lane: 'dreamina',
    model: 'seedance',
    prompt: 'A 2K upscale clip',
    mime: 'video/mp4',
    bytes: 32 * 1024 * 1024,
    createdAt: 1,
  };
  const audioAsset = {
    ...videoAsset,
    id: '550e8400-e29b-41d4-a716-446655440002',
    kind: 'audio',
    mime: 'audio/mpeg',
  };
  const clipBytes = new Uint8Array([0x00, 0x00, 0x00, 0x18, 0x66, 0x74, 0x79, 0x70]);
  const fetched = [];
  const reads = [];
  const saved = [];
  const errors = [];

  globalThis.fetch = async (url) => {
    fetched.push(String(url));
    return new Response(clipBytes, { status: 200, headers: { 'content-type': 'video/mp4' } });
  };
  const blobs = new Map();
  URL.createObjectURL = (blob) => {
    const href = `blob:test/save-${blobs.size}`;
    blobs.set(href, blob);
    return href;
  };
  URL.revokeObjectURL = () => {};
  window.HTMLAnchorElement.prototype.click = function click() {
    saved.push({ href: this.href, download: this.download, blob: blobs.get(this.href) });
  };

  try {
    const api = {
      invokeCapability: async ({ capability, args = [] }) => {
        reads.push([capability, args]);
        return { value: { base64: 'AAAA', mime: 'video/mp4' }, snapshot: null };
      },
    };
    const actions = createStudioMediaActions({
      api,
      assetUrl: (id, variant) => `mixdog-media://asset/${id}?variant=${variant}`,
      setCopiedAssetId: () => {},
      setError: (notice) => errors.push(notice),
      setHoverId: () => {},
    });

    await actions.saveAsset(videoAsset);
    assert.deepEqual(fetched, [`mixdog-media://asset/${videoAsset.id}?variant=original`]);
    assert.deepEqual(reads, [], 'desktop video Download must never read the original clip over RPC');
    assert.deepEqual(errors, []);
    assert.equal(saved.length, 1);
    assert.equal(saved[0].download, `mixdog-${videoAsset.id}.mp4`);
    assert.deepEqual(new Uint8Array(await saved[0].blob.arrayBuffer()), clipBytes);

    // Without a byte-lane URL, video/audio Download must fail instead of falling back to RPC.
    const noLane = createStudioMediaActions({
      api,
      assetUrl: () => '',
      setCopiedAssetId: () => {},
      setError: (notice) => errors.push(notice),
      setHoverId: () => {},
    });
    await noLane.saveAsset(videoAsset);
    await noLane.saveAsset(audioAsset);
    assert.deepEqual(reads, [], 'missing byte lane must not fall back to readMediaAsset for clips');
    assert.equal(errors.length, 2);
  } finally {
    globalThis.fetch = originalFetch;
    URL.createObjectURL = originalCreateObjectURL;
    URL.revokeObjectURL = originalRevokeObjectURL;
    window.HTMLAnchorElement.prototype.click = originalClick;
  }
});

test('hoverPreview never falls back to reading an inline original clip over readMediaAsset', async () => {
  const reads = [];
  const hovered = [];
  const videoAsset = {
    id: 'vid-hover',
    kind: 'video',
    lane: 'dreamina',
    model: 'seedance',
    prompt: 'Hovered clip',
    mime: 'video/mp4',
    bytes: 32 * 1024 * 1024,
    createdAt: 1,
  };
  const actions = createStudioMediaActions({
    api: {
      invokeCapability: async ({ capability, args = [] }) => {
        reads.push([capability, args]);
        return { value: { base64: 'AAAA', mime: 'video/mp4' }, snapshot: null };
      },
    },
    assetUrl: () => '',
    setCopiedAssetId: () => {},
    setError: () => {},
    setHoverId: (id) => hovered.push(id),
  });

  await actions.hoverPreview(videoAsset);
  assert.deepEqual(hovered, ['vid-hover']);
  assert.deepEqual(reads, [], 'hoverPreview must never call readMediaAsset for an inline original');
});

test('useStudioSelectedPreview never falls back to inline original RPC for video or audio', async () => {
  const reads = [];
  const errors = [];
  const api = {
    invokeCapability: async ({ capability, args = [] }) => {
      reads.push([capability, args]);
      return { value: { base64: 'AAAA', mime: 'image/png' }, snapshot: null };
    },
  };
  const videoAsset = {
    id: 'vid-selected',
    kind: 'video',
    lane: 'dreamina',
    model: 'seedance',
    prompt: 'Selected video',
    mime: 'video/mp4',
    bytes: 32 * 1024 * 1024,
    createdAt: 1,
  };
  const audioAsset = { ...videoAsset, id: 'aud-selected', kind: 'audio', mime: 'audio/mpeg' };
  const imageAsset = { ...videoAsset, id: 'img-selected', kind: 'image', mime: 'image/png' };

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const current = {};
  const assetUrl = () => '';
  const setError = (notice) => errors.push(notice);
  const Probe = ({ selected }) => {
    current.preview = useStudioSelectedPreview(api, assetUrl, false, selected, setError);
    return null;
  };

  try {
    await act(async () => {
      root.render(React.createElement(Probe, { selected: videoAsset }));
      await new Promise((resolve) => setTimeout(resolve, 10));
    });
    assert.deepEqual(reads, [], 'selected video without a byte lane must not call readMediaAsset');
    assert.equal(current.preview.url, '');

    await act(async () => {
      root.render(React.createElement(Probe, { selected: audioAsset }));
      await new Promise((resolve) => setTimeout(resolve, 10));
    });
    assert.deepEqual(reads, [], 'selected audio without a byte lane must not call readMediaAsset');
    assert.equal(current.preview.url, '');

    await act(async () => {
      root.render(React.createElement(Probe, { selected: imageAsset }));
      await new Promise((resolve) => setTimeout(resolve, 10));
    });
    assert.deepEqual(reads, [['readMediaAsset', ['img-selected', { variant: 'display', allowOriginal: true }]]]);
    assert.equal(current.preview.url, 'data:image/png;base64,AAAA');
    assert.deepEqual(errors, []);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('saveAsset still reads and saves a video after detail playback errors mark its media link broken', async () => {
  const videoAsset = {
    id: 'vid-unplayable-codec',
    kind: 'video',
    lane: 'dreamina',
    model: 'seedance',
    prompt: 'HEVC clip',
    mime: 'video/mp4',
    bytes: 4096,
    createdAt: 1,
  };
  const clipBytes = new Uint8Array([0, 0, 0, 24, 102, 116, 121, 112]);
  const originalFetch = globalThis.fetch;
  const originalCreateObjectURL = URL.createObjectURL;
  const originalRevokeObjectURL = URL.revokeObjectURL;
  const originalClick = window.HTMLAnchorElement.prototype.click;
  const fetched = [];
  const reads = [];
  const saved = [];
  const errors = [];

  globalThis.fetch = async (url) => {
    fetched.push(String(url));
    return new Response(clipBytes, { status: 200, headers: { 'content-type': 'video/mp4' } });
  };
  const blobs = new Map();
  URL.createObjectURL = (blob) => {
    const href = `blob:test/codec-save-${blobs.size}`;
    blobs.set(href, blob);
    return href;
  };
  URL.revokeObjectURL = () => {};
  window.HTMLAnchorElement.prototype.click = function click() {
    saved.push({ href: this.href, download: this.download, blob: blobs.get(this.href) });
  };

  const api = {
    mediaUrl: (id, variant) => `mixdog-media://asset/${id}?variant=${variant}`,
    invokeCapability: async ({ capability, args = [] }) => {
      reads.push([capability, args]);
      return { value: { base64: 'AAAA', mime: 'video/mp4' }, snapshot: null };
    },
  };

  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  let latest = null;
  function Harness() {
    const urls = useStudioMediaUrls(api, true);
    const actions = createStudioMediaActions({
      api,
      assetUrl: urls.assetUrl,
      setCopiedAssetId: () => {},
      setError: (notice) => errors.push(notice),
      setHoverId: () => {},
    });
    latest = { urls, actions };
    const mediaSrc = urls.assetUrl(videoAsset.id, 'original') || undefined;
    return React.createElement(StudioDetailStage, {
      asset: videoAsset,
      displayUrl: '',
      posterUrl: undefined,
      mediaSrc,
      localTransport: urls.localTransport,
      mediaForeground: true,
      onClose: () => {},
      onUrlBroken: urls.markUrlBroken,
      onZoomedChange: () => {},
    });
  }

  try {
    await act(async () => {
      root.render(React.createElement(Harness));
    });
    const video = host.querySelector('video');
    assert.equal(video.getAttribute('src'), 'mixdog-media://asset/vid-unplayable-codec?variant=original');

    // Simulate an unplayable codec error on the <video> element.
    await act(async () => {
      video.dispatchEvent(new window.Event('error'));
    });
    assert.equal(latest.urls.assetUrl(videoAsset.id, 'original'), '', 'playback error marks the playback URL broken');
    assert.equal(
      host.querySelector('video').hasAttribute('src'),
      false,
      'after playback breaks, video drops its src attribute instead of rendering src=""'
    );

    // Saving the clip must still succeed via the byte lane without reopening Studio or using RPC.
    await latest.actions.saveAsset(videoAsset);
    assert.deepEqual(errors, [], 'saving must not fail with "Couldn\'t read media file." after a playback error');
    assert.deepEqual(reads, [], 'saving must not fall back to readMediaAsset RPC for video');
    assert.deepEqual(fetched, ['mixdog-media://asset/vid-unplayable-codec?variant=original']);
    assert.equal(saved.length, 1);
    assert.equal(saved[0].download, 'mixdog-vid-unplayable-codec.mp4');
    assert.deepEqual(new Uint8Array(await saved[0].blob.arrayBuffer()), clipBytes);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    globalThis.fetch = originalFetch;
    URL.createObjectURL = originalCreateObjectURL;
    URL.revokeObjectURL = originalRevokeObjectURL;
    window.HTMLAnchorElement.prototype.click = originalClick;
  }
});

test('a new media session makes Studio media URLs again: a clip that failed meanwhile is tried again and plays on where it was', async () => {
  const { notifyMediaSessionChanged } = await import('./remote-file-preview.ts');
  let sid = 1;
  const api = { mediaUrl: (id, variant) => `mixdog-media://asset/${id}?variant=${variant}&sid=${sid}` };
  const asset = { id: 'vid-reconnect', kind: 'video', lane: 'l', model: 'm', prompt: 'p', mime: 'video/mp4', bytes: 1 };
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  function Harness() {
    const urls = useStudioMediaUrls(api, true);
    return React.createElement(StudioDetailStage, {
      asset,
      displayUrl: '',
      posterUrl: undefined,
      mediaSrc: urls.assetUrl(asset.id, 'original') || undefined,
      localTransport: urls.localTransport,
      mediaForeground: true,
      onClose: () => {},
      onUrlBroken: urls.markUrlBroken,
      onZoomedChange: () => {},
    });
  }
  try {
    await act(async () => root.render(React.createElement(Harness)));
    const video = host.querySelector('video');
    const set = (name, value) => Object.defineProperty(video, name, { value, writable: true, configurable: true });
    const emit = (type) => video.dispatchEvent(new window.Event(type));
    for (const [name, value] of [
      ['currentTime', 0],
      ['readyState', 1],
      ['duration', 60],
      ['paused', true],
    ]) {
      set(name, value);
    }
    video.play = () => {
      video.paused = false;
      emit('play');
      return Promise.resolve();
    };
    await act(async () => video.play());
    video.currentTime = 33;
    emit('timeupdate');
    // The stream breaks while the connection is replaced.
    await act(async () => emit('error'));
    assert.equal(video.hasAttribute('src'), false, 'the failed URL is dropped');
    sid = 2;
    await act(async () => notifyMediaSessionChanged());
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
    assert.equal(host.querySelector('video'), video, 'the same player');
    assert.equal(video.getAttribute('src'), 'mixdog-media://asset/vid-reconnect?variant=original&sid=2');
    Object.assign(video, { readyState: 0, currentTime: 0, paused: true });
    emit('emptied');
    assert.equal(video.paused, false, 'the clip that was playing asks for its new source at once');
    video.readyState = 1;
    emit('loadedmetadata');
    assert.equal(video.currentTime, 33, 'where it was, not 0 s');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('StudioDetailStage renders no empty src attribute on video or audio when there is no byte lane', async () => {
  const videoAsset = {
    id: 'vid-no-lane',
    kind: 'video',
    lane: 'dreamina',
    model: 'seedance',
    prompt: 'Clip without lane',
    mime: 'video/mp4',
    bytes: 1024,
    createdAt: 1,
  };
  const audioAsset = { ...videoAsset, id: 'aud-no-lane', kind: 'audio', mime: 'audio/mpeg' };
  const broken = [];
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);

  try {
    await act(async () => {
      root.render(
        React.createElement(StudioDetailStage, {
          asset: videoAsset,
          displayUrl: '',
          posterUrl: '',
          mediaSrc: '',
          localTransport: false,
          mediaForeground: true,
          onClose: () => {},
          onUrlBroken: (id, variant) => broken.push([id, variant]),
          onZoomedChange: () => {},
        })
      );
    });
    const video = host.querySelector('video');
    assert.ok(video, 'video element renders');
    assert.equal(video.hasAttribute('src'), false, 'video must not render src="" when mediaSrc is empty');
    assert.equal(video.getAttribute('src'), null);
    assert.equal(video.hasAttribute('poster'), false, 'video must not render poster="" when posterUrl is empty');

    await act(async () => {
      root.render(
        React.createElement(StudioDetailStage, {
          asset: audioAsset,
          displayUrl: '',
          posterUrl: undefined,
          mediaSrc: '',
          localTransport: false,
          mediaForeground: true,
          onClose: () => {},
          onUrlBroken: (id, variant) => broken.push([id, variant]),
          onZoomedChange: () => {},
        })
      );
    });
    const audio = host.querySelector('audio');
    assert.ok(audio, 'audio element renders');
    assert.equal(audio.hasAttribute('src'), false, 'audio must not render src="" when mediaSrc is empty');
    assert.equal(audio.getAttribute('src'), null);
    assert.deepEqual(broken, []);

    await act(async () => {
      root.render(
        React.createElement(StudioDetailStage, {
          asset: videoAsset,
          displayUrl: '',
          posterUrl: 'mixdog-media://asset/vid-no-lane?variant=thumb',
          mediaSrc: 'mixdog-media://asset/vid-no-lane?variant=original',
          localTransport: true,
          mediaForeground: true,
          onClose: () => {},
          onUrlBroken: (id, variant) => broken.push([id, variant]),
          onZoomedChange: () => {},
        })
      );
    });
    const readyVideo = host.querySelector('video');
    assert.equal(readyVideo.getAttribute('src'), 'mixdog-media://asset/vid-no-lane?variant=original');
    assert.equal(readyVideo.getAttribute('poster'), 'mixdog-media://asset/vid-no-lane?variant=thumb');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('a phone gallery packs its rows for its own width: two a row at rest, one to four by the slider', () => {
  const width = 366;
  const works = Array.from({ length: 12 }, (_, index) => ({ id: String(index) }));
  const rowsOf = (step, ratios) => {
    const height = studioTargetRowHeight(studioGridColumns(step, true), width);
    return justifiedRows(works, ratios, width, height, STUDIO_GRID_GAP, width, true);
  };
  const square = Object.fromEntries(works.map(({ id }) => [id, 1]));
  assert.deepEqual(
    [3, 4, 5, 6].map((step) => rowsOf(step, square)[0].length),
    [1, 2, 3, 4]
  );
  const portrait = Object.fromEntries(works.map(({ id }) => [id, 9 / 16]));
  assert.deepEqual(
    rowsOf(3, portrait).map((row) => row.map((tile) => Math.round(tile.width))),
    works.map(() => [width]),
    'one column: each picture fills its line, the last one too'
  );
  const shapes = [1, 9 / 16, 16 / 9, 3 / 4, 1, 3 / 2, 21 / 9, 4 / 5, 9 / 16, 16 / 9, 2 / 3, 1];
  const mixed = rowsOf(4, Object.fromEntries(works.map(({ id }, index) => [id, shapes[index]])));
  for (const tile of mixed.flat()) {
    assert.ok(tile.width >= 90 && tile.height >= 110, `${tile.width} x ${tile.height}`);
  }
  assert.equal(studioGridColumns(4, false), 4, 'a PC keeps a column a step');
});

test('on a phone the strip sizes, selects and cleans up, and the boards open as a sheet', async () => {
  document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const done = [];
  let sizing;
  function Studio({ works, selecting }) {
    ({ sizing } = useStudioPaneStrip({
      pane: 'p',
      balance: 1240,
      total: 30,
      visibleCount: works,
      selecting,
      onSelecting: (next) => done.push(next),
      onCleanUp: (filter) => done.push(filter),
    }));
    const board = { boards: [{ id: 'winter', name: 'Winter' }], openId: '', onSelect: (id) => done.push(id) };
    return React.createElement(
      React.Fragment,
      null,
      React.createElement(StudioStripTools, { leafId: 'p' }),
      React.createElement(StudioStripTools, { leafId: 'another pane' }),
      React.createElement(StudioBoardPicker, board)
    );
  }
  const draw = (props) => act(async () => root.render(React.createElement(Studio, props)));
  const press = (node) =>
    act(async () => {
      node.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true }));
      node.click();
    });
  const tools = () => [...host.querySelectorAll('.pane-dock-toggle')];
  const rows = () => [...document.querySelectorAll('[data-phone-sheet] button[data-action-id]')];
  try {
    await draw({ works: 30, selecting: false });
    assert.equal(tools().length, 3, 'the pane’s own three, none on another’s strip');
    const [size, select, more] = tools();
    await press(size);
    assert.equal(sizing, true);
    assert.equal(size.getAttribute('aria-pressed'), 'true');
    await press(select);
    await press(more);
    assert.deepEqual(
      rows().map((row) => [row.dataset.actionId, row.classList.contains('danger')]),
      [
        ['credits', false],
        ['older-7', true],
        ['older-30', true],
        ['older-90', true],
        ['missing', true],
        ['all', true],
      ]
    );
    assert.match(rows()[0].textContent, /1,240/);
    assert.match(rows().at(-1).textContent, /30/);
    await press(rows().at(-1));
    assert.equal(rows().length, 0);

    await draw({ works: 30, selecting: true });
    assert.equal(select.getAttribute('aria-pressed'), 'true');
    await press(more);
    assert.equal(rows().length, 0, 'nothing is cleaned up while selecting');
    await press(select);

    await draw({ works: 0, selecting: false });
    await press(select);
    assert.equal(select.getAttribute('aria-disabled'), 'true', 'nothing to select');

    await press(host.querySelector('.mx-select-trigger'));
    const sheet = document.querySelector('[data-phone-sheet]');
    await press([...sheet.querySelectorAll('[role="option"]')].at(-1));
    assert.deepEqual(done, [true, { all: true }, false, 'winter']);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
  }
});
