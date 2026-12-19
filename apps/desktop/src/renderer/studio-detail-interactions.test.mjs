import assert from 'node:assert/strict';
import test, { after, mock } from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
const { overrideConfirmAction } = await import('./app-confirm.tsx');

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: [
    'navigator',
    'Element',
    'HTMLElement',
    'HTMLInputElement',
    'HTMLTextAreaElement',
    'HTMLSelectElement',
    'HTMLVideoElement',
    'Image',
    'FileReader',
  ],
  actEnvironment: false,
});
// Studio builds reference and share files itself; the jsdom reader accepts
// only jsdom Blobs.
globalThis.Blob = dom.window.Blob;
globalThis.File = dom.window.File;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
dom.window.HTMLElement.prototype.attachEvent = () => {};
dom.window.HTMLElement.prototype.detachEvent = () => {};
window.matchMedia = () => ({
  matches: false,
  addEventListener() {},
  removeEventListener() {},
});
mock.timers.enable({ apis: ['setTimeout', 'setInterval'] });
after(() => mock.timers.reset());
window.setTimeout = (...args) => globalThis.setTimeout(...args);
window.clearTimeout = (id) => globalThis.clearTimeout(id);
window.setInterval = (...args) => globalThis.setInterval(...args);
window.clearInterval = (id) => globalThis.clearInterval(id);
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);

const advance = async (ms = 20) => {
  const step = Math.max(1, Math.ceil(ms / 4));
  for (let elapsed = 0; elapsed < ms; elapsed += step) {
    await new Promise((resolve) => setImmediate(resolve));
    mock.timers.tick(Math.min(step, ms - elapsed));
  }
  await new Promise((resolve) => setImmediate(resolve));
  mock.timers.tick(0);
  await new Promise((resolve) => setImmediate(resolve));
};
const settle = (ms = 20) => act(() => advance(ms));
globalThis.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
// jsdom lays nothing out; the detail's picture zooms from its fitted size.
Object.defineProperty(dom.window.HTMLImageElement.prototype, 'offsetWidth', { configurable: true, get: () => 400 });
Object.defineProperty(dom.window.HTMLImageElement.prototype, 'offsetHeight', { configurable: true, get: () => 300 });

const PIXEL =
  'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ' +
  'AAAADUlEQVR42mNk+M/wHwAEAQH/2kGLWQAAAABJRU5ErkJggg==';
const assets = [
  {
    id: 'asset-newer',
    kind: 'image',
    lane: 'gemini',
    model: 'image-model',
    prompt: 'Newer image',
    options: { aspectRatio: '1:1' },
    mime: 'image/png',
    bytes: 100,
    createdAt: 2,
  },
  {
    id: 'asset-older',
    kind: 'image',
    lane: 'gemini',
    model: 'image-model',
    prompt: 'Older image',
    options: { aspectRatio: '1:1' },
    mime: 'image/png',
    bytes: 100,
    createdAt: 1,
  },
];
const lane = {
  id: 'gemini',
  label: 'Gemini',
  authType: 'api',
  authProvider: 'google',
  authenticated: true,
  kinds: ['image'],
  image: {
    models: [{ id: 'image-model', label: 'Image model' }],
    defaultModel: 'image-model',
    controls: { aspectRatio: ['1:1'], maxReferences: 3 },
  },
  video: null,
};

const {
  readStudioDraftMetadata,
  writeStudioAssetMask,
  writeStudioAssetReferences,
  writeStudioDraftClips,
  writeStudioDraftMetadata,
  writeStudioDraftReferences,
} = await import('./studio-draft-cache.ts');
const { StudioPane } = await import('./StudioView.tsx');
const { DESKTOP_TOAST_DISMISS_EVENT, DESKTOP_TOAST_EVENT } = await import('./desktop-toasts.tsx');
const { contentLocalStorage } = await import('./remote-conversation-privacy.ts');
const clearStudioDraft = () => {
  window.localStorage.clear();
  contentLocalStorage().removeItem('mixdog.studio-draft.v1');
};

async function renderDetailStudio() {
  window.localStorage.clear();
  const record = { opened: [], openedReferences: [], revealed: [], generations: [], rememberedDefaults: [] };
  const referenceStore = memoryReferenceStore();
  await writeStudioAssetReferences('asset-older', [{ base64: 'cmVmZXJlbmNl', mime: 'image/png' }], referenceStore);
  await writeStudioDraftReferences(
    [
      { base64: 'Zmlyc3Q=', mime: 'image/png' },
      { base64: 'c2Vjb25k', mime: 'image/jpeg' },
    ],
    referenceStore
  );
  const base = detailApi();
  const api = {
    ...base,
    openAttachmentImage: async (url, name) => {
      record.openedReferences.push({ url, name });
    },
    openMediaAsset: async (id) => {
      record.opened.push(id);
    },
    openMediaFolder: async (id) => {
      record.revealed.push(id);
    },
    invokeCapability: async (request) => {
      const { capability, args = [] } = request;
      if (capability === 'startMediaJob') {
        record.generations.push(args[0]);
        return {
          value: {
            id: 'regenerated-job',
            status: 'running',
            kind: 'image',
            lane: 'gemini',
            model: 'image-model',
            options: args[0].options,
            progress: 0,
            assetId: null,
            error: null,
          },
          snapshot: null,
        };
      }
      if (capability === 'getMediaJob') return { value: null, snapshot: null };
      if (capability === 'setMediaDefault') record.rememberedDefaults.push(args[0]);
      return base.invokeCapability(request);
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => {
    root.render(React.createElement(StudioPane, { api, referenceStore }));
    await advance(25);
  });
  return {
    host,
    record,
    render: (props) => act(async () => root.render(React.createElement(StudioPane, { api, referenceStore, ...props }))),
    async unmount() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

// A key reaches a control the way typing does: with the control focused.
const pressArrow = (key, target = window) =>
  act(async () => {
    target.focus?.();
    target.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true }));
  });

test('Studio leaves runtime defaults alone when opening or browsing models without generating', async () => {
  clearStudioDraft();
  const studio = await renderDetailStudio();
  try {
    assert.equal(studio.host.querySelectorAll('.studio-tile-open').length, 2);
    assert.deepEqual(studio.record.rememberedDefaults, [], 'an unpicked stand-in never overwrites media defaults');

    await act(async () => document.querySelector('.studio-model-trigger')?.click());
    await act(async () => document.querySelector('.model-option-row')?.click());
    assert.deepEqual(
      studio.record.rememberedDefaults,
      [],
      'browsing models without generating never overwrites Settings defaults'
    );
  } finally {
    await studio.unmount();
  }
});

test('a reference chip opens its image', async () => {
  const studio = await renderDetailStudio();
  try {
    const referenceButtons = [...studio.host.querySelectorAll('.studio-ref-open')];
    assert.equal(referenceButtons.length, 2);
    await act(async () => referenceButtons[0].click());
    assert.deepEqual(studio.record.openedReferences, [
      {
        url: 'data:image/png;base64,Zmlyc3Q=',
        name: 'reference-1.png',
      },
    ]);
  } finally {
    await studio.unmount();
  }
});

test('dragging a reference chip reorders the references', async () => {
  const studio = await renderDetailStudio();
  try {
    const referenceTiles = [...studio.host.querySelectorAll('.studio-ref')];
    const dataTransfer = {
      effectAllowed: '',
      dropEffect: '',
      value: '',
      setData(_type, value) {
        this.value = value;
      },
      getData() {
        return this.value;
      },
      setDragImage() {},
    };
    referenceTiles[1].getBoundingClientRect = () => ({
      left: 0,
      width: 44,
      top: 0,
      right: 44,
      bottom: 44,
      height: 44,
      x: 0,
      y: 0,
      toJSON() {},
    });
    const drag = (type, target, clientX = 0) => {
      const event = new window.Event(type, { bubbles: true, cancelable: true });
      Object.defineProperty(event, 'dataTransfer', { value: dataTransfer });
      Object.defineProperty(event, 'clientX', { value: clientX });
      target.dispatchEvent(event);
    };
    await act(async () => {
      drag('dragstart', referenceTiles[0]);
      drag('dragover', referenceTiles[1], 40);
      drag('drop', referenceTiles[1], 40);
    });
    assert.equal(studio.host.querySelector('.studio-ref-open img')?.src, 'data:image/jpeg;base64,c2Vjb25k');
  } finally {
    await studio.unmount();
  }
});

test('Studio detail navigates with plain arrow keys and leaves typing controls their own', async () => {
  const studio = await renderDetailStudio();
  const { host } = studio;
  try {
    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    assert.equal(host.querySelector('.studio-detail-prompt')?.textContent, 'Newer image');
    await pressArrow('ArrowRight');
    assert.equal(host.querySelector('.studio-detail-prompt')?.textContent, 'Older image');

    await pressArrow('ArrowLeft', host.querySelector('textarea[aria-label="Generation prompt"]'));
    assert.equal(
      host.querySelector('.studio-detail-prompt')?.textContent,
      'Older image',
      'typing controls must retain their own arrow-key behavior'
    );

    await pressArrow('ArrowLeft');
    assert.equal(host.querySelector('.studio-detail-prompt')?.textContent, 'Newer image');
  } finally {
    await studio.unmount();
  }
});

test('Studio detail zooms its picture in the app, opens it in the default app and reveals its folder', async () => {
  const studio = await renderDetailStudio();
  const { host } = studio;
  try {
    await act(async () => host.querySelectorAll('.studio-tile-open')[1].click());
    await act(async () => host.querySelector('.studio-detail-media-open').click());
    assert.equal(host.querySelector('.studio-detail').getAttribute('data-zoomed'), 'true', 'a click zooms in');
    assert.deepEqual(studio.record.opened, [], 'the click opens nothing outside the app');
    // Panning holds the pointer captured, so the browser hands the next click to the frame, not the picture.
    await act(async () => host.querySelector('.studio-zoom').click());
    assert.equal(host.querySelector('.studio-detail').getAttribute('data-zoomed'), null, 'a second click fits it');

    // Escape from the zoom bar fits the picture and keeps focus in the viewer as the bar goes.
    await act(async () => host.querySelector('.studio-detail-media-open').click());
    const barButton = host.querySelector('.studio-zoom-bar button');
    barButton.focus();
    await act(async () =>
      barButton.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    );
    assert.equal(host.querySelector('.studio-detail').getAttribute('data-zoomed'), null, 'Escape fits it first');
    assert.equal(document.activeElement, host.querySelector('.studio-detail-media-open'), 'focus stays on the picture');

    await act(async () => detailAction(host, 'Open').click());
    assert.deepEqual(studio.record.opened, ['asset-older']);

    const folder = detailAction(host, 'Folder');
    assert.ok(folder);
    await act(async () => folder.click());
    assert.deepEqual(studio.record.revealed, ['asset-older']);
  } finally {
    await studio.unmount();
  }
});

test('the detail takes focus as it opens and hands it back to the tile of the work it closes on', async () => {
  const studio = await renderDetailStudio();
  const { host } = studio;
  try {
    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    const viewer = host.querySelector('.studio-detail');
    assert.equal(viewer.getAttribute('aria-modal'), 'true');
    assert.equal(document.activeElement, viewer, 'focus moves into the viewer');
    const controls = [...viewer.querySelectorAll('button:not(:disabled)')];
    const tab = async (target, shiftKey = false) => {
      target.focus();
      const event = new window.KeyboardEvent('keydown', { key: 'Tab', shiftKey, bubbles: true, cancelable: true });
      await act(async () => target.dispatchEvent(event));
      return event;
    };
    assert.ok((await tab(controls.at(-1))).defaultPrevented, 'Tab from the last control stays in the viewer');
    assert.equal(document.activeElement, controls[0], 'and goes round to its first control');
    await tab(controls[0], true);
    assert.equal(document.activeElement, controls.at(-1), 'Shift+Tab from the first goes round to the last');
    await pressArrow('ArrowRight', viewer);
    await pressArrow('Escape', viewer);
    assert.equal(host.querySelector('.studio-detail'), null);
    assert.equal(
      document.activeElement,
      host.querySelector('.studio-tile[data-studio-asset-id="asset-older"] .studio-tile-open'),
      'focus returns to the tile of the work shown last'
    );
  } finally {
    await studio.unmount();
  }
});

test('selecting reads as selection, checks a Shift range, deselects all and leaves on Escape over a closed select', async () => {
  const studio = await renderDetailStudio();
  const { host } = studio;
  const count = () => host.querySelector('.studio-selection-count')?.textContent;
  const button = (label) => [...host.querySelectorAll('button')].find((entry) => entry.textContent.trim() === label);
  try {
    await act(async () => host.querySelector('.studio-select-mode').click());
    const tiles = host.querySelectorAll('.studio-tile-open');
    assert.equal(tiles[0].getAttribute('aria-label'), 'Select image: Newer image');
    await act(async () => tiles[0].click());
    await act(async () =>
      tiles[1].dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, shiftKey: true }))
    );
    assert.equal(count(), '2 selected', 'Shift checks every work from the last one clicked');
    await act(async () => button('Deselect all').click());
    assert.equal(count(), '0 selected');
    assert.ok(button('Select all'), 'Select all comes back');

    await act(async () => tiles[0].click());
    const boardSelect = host.querySelector('.studio-selection-board .mx-select-trigger');
    boardSelect.focus();
    const escapeKey = new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
    await act(async () => boardSelect.dispatchEvent(escapeKey));
    assert.equal(host.querySelector('.studio-selection-bar'), null, 'a closed select lets Escape leave selecting');
  } finally {
    await studio.unmount();
  }
});

test('Escape closes the detail only from the focused pane and not from the composer', async () => {
  const studio = await renderDetailStudio();
  const { host } = studio;
  try {
    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    const prompt = host.querySelector('textarea[aria-label="Generation prompt"]');
    const pressEscape = async (target) => {
      const event = new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
      await act(async () => {
        target.focus?.();
        target.dispatchEvent(event);
      });
      return event;
    };
    const composerEscape = await pressEscape(prompt);
    assert.ok(host.querySelector('.studio-detail'), 'the composer keeps its own Escape');
    assert.equal(composerEscape.defaultPrevented, false);
    document.activeElement?.blur();
    await studio.render({ focused: false });
    const otherPaneEscape = await pressEscape(document.body);
    assert.ok(host.querySelector('.studio-detail'), 'a page Escape belongs to the focused pane, not this one');
    assert.equal(otherPaneEscape.defaultPrevented, false);
    await studio.render({ focused: true });
    await pressEscape(document.body);
    assert.equal(host.querySelector('.studio-detail'), null, 'Escape with focus on body closes the detail viewer');
  } finally {
    await studio.unmount();
  }
});

test('Studio detail regenerates with the references stored for the asset', async () => {
  const studio = await renderDetailStudio();
  const { host } = studio;
  try {
    await act(async () => host.querySelectorAll('.studio-tile-open')[1].click());
    assert.equal(host.querySelector('.studio-detail-prompt')?.textContent, 'Older image');
    const regenerate = detailAction(host, 'Regenerate');
    assert.ok(regenerate);
    await act(async () => regenerate.click());
    assert.deepEqual(studio.record.generations[0].references, [{ base64: 'cmVmZXJlbmNl', mime: 'image/png' }]);
  } finally {
    await studio.unmount();
  }
});

test('a picture is edited by the model in use, and an edited picture regenerates as the same edit', async () => {
  window.localStorage.clear();
  const started = [];
  const editingLane = {
    ...lane,
    image: {
      ...lane.image,
      models: [{ id: 'image-model', label: 'Image model', edits: { cutout: {}, area: {}, retouch: {} } }],
    },
  };
  const source = { ...assets[1], id: 'asset-source', prompt: 'A red square' };
  const edited = {
    ...assets[0],
    id: 'asset-edited',
    prompt: 'A blue square',
    edit: { id: 'area', assetId: 'asset-source', instruction: 'make it blue' },
  };
  const referenceStore = memoryReferenceStore();
  await writeStudioAssetMask('asset-edited', 'data:image/png;base64,bWFzaw==', referenceStore);
  const api = {
    mediaUrl: () => PIXEL,
    invokeCapability: async ({ capability, args = [] }) => {
      if (capability === 'listMediaLanes') return { value: [editingLane], snapshot: null };
      if (capability === 'listMediaAssets') {
        const rows = args[0]?.kind === 'image' && !args[0]?.offset ? [edited, source] : [];
        return { value: { assets: rows, total: rows.length }, snapshot: null };
      }
      if (capability === 'setMediaDefault') return { value: args[0], snapshot: null };
      if (capability === 'startMediaJob') {
        started.push(args[0]);
        const job = {
          id: `job-${started.length}`,
          status: 'running',
          kind: 'image',
          lane: 'gemini',
          model: 'image-model',
        };
        return { value: { ...job, progress: 0, assetId: null, error: null }, snapshot: null };
      }
      if (capability === 'getMediaJob') return { value: null, snapshot: null };
      throw new Error(`unexpected capability: ${capability}`);
    },
  };
  const studio = await renderStudio(api, referenceStore);
  const { host } = studio;
  const open = (prompt) =>
    act(async () =>
      [...host.querySelectorAll('button.studio-tile-open')]
        .find((tile) => tile.getAttribute('aria-label')?.endsWith(prompt))
        .click()
    );
  try {
    await open('A red square');
    const cutout = [...host.querySelectorAll('.studio-detail-block--edits button')].find((button) =>
      button.textContent.includes('Remove background')
    );
    await act(async () => cutout.click());
    assert.equal(started[0].model, 'image-model');
    assert.deepEqual(started[0].edit, { id: 'cutout', assetId: 'asset-source' });

    await open('A blue square');
    await act(async () => detailAction(host, 'Regenerate').click());
    assert.equal(started[1].model, 'image-model');
    assert.deepEqual(started[1].edit, {
      id: 'area',
      assetId: 'asset-source',
      instruction: 'make it blue',
      mask: 'data:image/png;base64,bWFzaw==',
    });
  } finally {
    await studio.unmount();
  }
});

test('the area editor keeps its picture on the RPC fallback when the viewer under it closes', async () => {
  window.localStorage.clear();
  const editingLane = {
    ...lane,
    image: {
      ...lane.image,
      models: [{ id: 'image-model', label: 'Image model', edits: { area: {}, retouch: {} } }],
    },
  };
  const api = {
    // No byte lane: the picture arrives as an RPC payload.
    mediaUrl: () => '',
    invokeCapability: async ({ capability, args = [] }) => {
      if (capability === 'listMediaLanes') return { value: [editingLane], snapshot: null };
      if (capability === 'listMediaAssets') {
        const rows = args[0]?.kind === 'image' && !args[0]?.offset ? assets : [];
        return { value: { assets: rows, total: rows.length }, snapshot: null };
      }
      if (capability === 'readMediaAsset') {
        return { value: { base64: PIXEL.split(',')[1], mime: 'image/png' }, snapshot: null };
      }
      if (capability === 'setMediaDefault') return { value: args[0], snapshot: null };
      throw new Error(`unexpected capability: ${capability}`);
    },
  };
  const RealImage = globalThis.Image;
  // jsdom loads no pictures; this one answers as soon as it is given a source.
  globalThis.Image = class {
    naturalWidth = 0;
    naturalHeight = 0;
    set src(value) {
      queueMicrotask(() => {
        if (!value) return;
        this.naturalWidth = 400;
        this.naturalHeight = 300;
        this.onload?.();
      });
    }
  };
  const { openStudioBoard } = await import('./studio-boards.ts');
  const studio = await renderStudio(api, memoryReferenceStore());
  const { host } = studio;
  const loading = () => host.querySelector('.studio-paint-room [role="status"]');
  try {
    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    await settle();
    const area = [...host.querySelectorAll('.studio-detail-block--edits button')].find((button) =>
      button.textContent.includes('Edit area')
    );
    await act(async () => area.click());
    await settle();
    assert.ok(host.querySelector('.studio-paint'));
    assert.equal(loading(), null, 'the editor has its picture');

    // Another board opens: the viewer under the editor closes, the editor stays on its picture.
    await act(async () => {
      openStudioBoard('b-other');
      await advance(20);
    });
    assert.equal(host.querySelector('.studio-detail:not(.studio-paint)'), null, 'the viewer closed');
    assert.ok(host.querySelector('.studio-paint'), 'the editor stays open');
    assert.equal(loading(), null, 'the editor does not fall back to waiting for its picture');
  } finally {
    openStudioBoard('');
    globalThis.Image = RealImage;
    await studio.unmount();
  }
});

test('a Select all answered after the selection changed by hand leaves that selection alone', async () => {
  window.localStorage.clear();
  let answer;
  const base = detailApi();
  const api = {
    ...base,
    invokeCapability: async (request) => {
      if (request.capability === 'deleteMediaAssets' && request.args?.[0]?.dryRun) {
        await new Promise((resolve) => {
          answer = resolve;
        });
        return { value: { ids: assets.map((asset) => asset.id) }, snapshot: null };
      }
      return base.invokeCapability(request);
    },
  };
  const studio = await renderStudio(api, memoryReferenceStore());
  const { host } = studio;
  const count = () => host.querySelector('.studio-selection-count')?.textContent;
  const button = (label) => [...host.querySelectorAll('button')].find((entry) => entry.textContent.trim() === label);
  try {
    await settle();
    await act(async () => host.querySelector('.studio-select-mode').click());
    await act(async () => button('Select all').click());
    await act(async () => host.querySelectorAll('.studio-tile-open')[1].click());
    await act(async () => {
      answer();
      await advance(10);
    });
    assert.equal(count(), '1 selected', 'the late answer does not replace what was picked since');
  } finally {
    await studio.unmount();
  }
});

test('Studio detail keeps an expanded prompt until another asset opens', async () => {
  window.localStorage.clear();
  const api = {
    mediaUrl: () => PIXEL,
    invokeCapability: async ({ capability, args = [] }) => {
      if (capability === 'listMediaLanes') return { value: [lane], snapshot: null };
      if (capability === 'listMediaAssets') {
        const rows = args[0]?.kind === 'image' ? assets : [];
        return { value: { assets: rows, total: rows.length }, snapshot: null };
      }
      if (capability === 'readMediaAsset') {
        return { value: { base64: PIXEL.split(',')[1], mime: 'image/png' }, snapshot: null };
      }
      if (capability === 'setMediaDefault') return { value: args[0], snapshot: null };
      throw new Error(`unexpected capability: ${capability}`);
    },
  };
  const referenceStore = {
    async read() {
      return undefined;
    },
    async write() {},
    async remove() {},
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const promptOpen = () => host.querySelector('.studio-detail-prompt')?.getAttribute('data-open') === 'true';

  try {
    await act(async () => {
      root.render(React.createElement(StudioPane, { api, referenceStore }));
      await advance(25);
    });
    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    await act(async () => host.querySelector('.studio-detail-prompt').click());
    assert.equal(promptOpen(), true);

    // A broken display rendition re-runs the preview read for the SAME asset;
    // that must not fold the prompt the reader just expanded.
    await act(async () => {
      host.querySelector('.studio-detail-media-open img').dispatchEvent(new window.Event('error'));
      await advance(10);
    });
    assert.equal(host.querySelector('.studio-detail-prompt')?.textContent, 'Newer image');
    assert.equal(promptOpen(), true);

    await act(async () => {
      window.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    });
    assert.equal(host.querySelector('.studio-detail-prompt')?.textContent, 'Older image');
    assert.equal(promptOpen(), false, 'a newly opened asset starts with its prompt collapsed');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('Studio becomes ready while its first thumbnail is still loading', async () => {
  window.localStorage.clear();
  let readyCount = 0;
  const referenceStore = memoryReferenceStore();
  const api = {
    mediaUrl: () => '',
    invokeCapability: async ({ capability, args = [] }) => {
      if (capability === 'listMediaLanes') return { value: [lane], snapshot: null };
      if (capability === 'listMediaAssets') {
        const rows = args[0]?.kind === 'image' ? assets.slice(0, 1) : [];
        return { value: { assets: rows, total: rows.length }, snapshot: null };
      }
      if (capability === 'readMediaAsset') return new Promise(() => {});
      if (capability === 'setMediaDefault') return { value: args[0], snapshot: null };
      throw new Error(`unexpected capability: ${capability}`);
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);

  try {
    await act(async () => {
      root.render(
        React.createElement(StudioPane, {
          api,
          referenceStore,
          onReady: () => {
            readyCount += 1;
          },
        })
      );
    });
    for (let attempt = 0; attempt < 10 && readyCount === 0; attempt += 1) {
      await act(async () => {
        await advance(10);
      });
    }
    assert.equal(readyCount, 1);
    assert.ok(
      host.querySelector('.studio-thumbnail-loading'),
      'the pane should reveal independently while the tile keeps its own loader'
    );
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('Studio becomes ready while a stand-in shows for a remembered model it cannot reach', async () => {
  clearStudioDraft();
  writeStudioDraftMetadata({
    kind: 'image',
    laneId: 'dreamina',
    model: 'seedream',
    routes: { image: { laneId: 'dreamina', model: 'seedream' } },
    options: { aspectRatio: '21:9' },
    prompt: '',
  });
  let readyCount = 0;
  const api = {
    mediaUrl: () => '',
    invokeCapability: async ({ capability, args = [] }) => {
      if (capability === 'listMediaLanes') return { value: [lane], snapshot: null };
      if (capability === 'listMediaAssets') return { value: { assets: [], total: 0 }, snapshot: null };
      if (capability === 'setMediaDefault') return { value: args[0], snapshot: null };
      throw new Error(`unexpected capability: ${capability}`);
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);

  try {
    await act(async () => {
      root.render(
        React.createElement(StudioPane, {
          api,
          referenceStore: memoryReferenceStore(),
          onReady: () => {
            readyCount += 1;
          },
        })
      );
    });
    for (let attempt = 0; attempt < 10 && readyCount === 0; attempt += 1) {
      await act(async () => {
        await advance(10);
      });
    }
    assert.equal(readyCount, 1);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    clearStudioDraft();
  }
});

test('a catalog outage notice names the catalog, not an unavailable model', async () => {
  const outage = {
    id: 'openrouter',
    label: 'OpenRouter',
    authType: 'api-key',
    authProvider: 'openrouter',
    authenticated: true,
    supportedKinds: ['image'],
    kinds: [],
    image: null,
    video: null,
    catalogErrorCode: 'MEDIA_CATALOG_UNAVAILABLE',
    catalogError: 'OpenRouter (API key): Model catalog unavailable. Retry after checking the provider connection.',
  };
  const api = detailApi();
  const base = api.invokeCapability;
  api.invokeCapability = async (request) =>
    request.capability === 'listMediaLanes' ? { value: [lane, outage], snapshot: null } : base(request);
  const studio = await renderStudio(api, memoryReferenceStore());
  try {
    const notice = studio.host.querySelector('.studio-dock .studio-notice[data-tone="danger"]');
    assert.ok(notice, 'the outage is reported');
    assert.match(notice.textContent, /OpenRouter \(API key\): Model catalog unavailable/);
    assert.doesNotMatch(notice.textContent, /isn't available for this account|Choose another model/);
  } finally {
    await studio.unmount();
  }
});

const nanoLane = {
  id: 'nano-gpt',
  label: 'NanoGPT',
  authType: 'api-key',
  authProvider: 'nano-gpt',
  authenticated: true,
  supportedKinds: ['image'],
  kinds: [],
  image: null,
  video: null,
};

async function renderSlowCatalogStudio(initialNano) {
  let nanoState = initialNano;
  const laneCalls = [];
  const api = detailApi();
  const base = api.invokeCapability;
  api.invokeCapability = async (request) => {
    if (request.capability !== 'listMediaLanes') return base(request);
    laneCalls.push(request.args);
    return { value: [lane, nanoState], snapshot: null };
  };
  const studio = await renderStudio(api, memoryReferenceStore());
  const openModels = async () => {
    await act(async () => document.querySelector('.studio-model-trigger').click());
    return [...document.querySelectorAll('.model-option-row')].map((row) => ({
      text: row.textContent,
      disabled: row.disabled,
    }));
  };
  const closeModels = async () => {
    for (let closed = 0; closed < 2; closed += 1) {
      await act(async () =>
        document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      );
    }
  };
  return {
    studio,
    laneCalls,
    openModels,
    closeModels,
    setNano(next) {
      nanoState = next;
    },
  };
}

test('a slow gateway catalog is listed as loading in the model list', async () => {
  const harness = await renderSlowCatalogStudio({ ...nanoLane, catalogPending: true });
  try {
    assert.ok(
      harness.laneCalls[0]?.[0]?.budgetMs > 0,
      'Studio bounds the listing so one slow catalog cannot hold the pane'
    );
    const rows = await harness.openModels();
    assert.ok(
      rows.some((row) => row.text.startsWith('Image model')),
      'the ready lane stays usable'
    );
    const loading = rows.find((row) => row.text.includes('NanoGPT'));
    assert.ok(loading, 'the slow lane is listed instead of vanishing');
    assert.match(loading.text, /Loading models…/);
    assert.equal(loading.disabled, true);
    await harness.closeModels();
  } finally {
    await harness.studio.unmount();
  }
});

test('a pending gateway catalog is polled again and its late models become choosable', async () => {
  const harness = await renderSlowCatalogStudio({ ...nanoLane, catalogPending: true });
  try {
    harness.setNano({
      ...nanoLane,
      kinds: ['image'],
      image: { defaultModel: 'hidream', controls: {}, models: [{ id: 'hidream', label: 'HiDream', controls: {} }] },
    });
    await settle(1_200);
    assert.ok(harness.laneCalls.length >= 2, 'a pending catalog is polled again');
    const rows = await harness.openModels();
    assert.ok(
      rows.some((row) => row.text.startsWith('HiDream') && !row.disabled),
      'the late models become choosable'
    );
    await harness.closeModels();
  } finally {
    await harness.studio.unmount();
  }
});

test('a failed gateway catalog says so in the model list and offers Retry', async () => {
  const harness = await renderSlowCatalogStudio({
    ...nanoLane,
    catalogErrorCode: 'MEDIA_CATALOG_TIMEOUT',
    catalogError: 'NanoGPT (API key): Model catalog request timed out. Retry after checking the connection.',
  });
  try {
    const rows = await harness.openModels();
    const row = rows.find((entry) => entry.text.includes('NanoGPT'));
    assert.match(row.text, /Couldn't load models/);
    assert.ok(
      [...harness.studio.host.querySelectorAll('.studio-dock button')].some(
        (button) => button.textContent === 'Reload models'
      ),
      'a failed catalog offers to load the models again'
    );
    assert.match(harness.studio.host.textContent, /Model catalog request timed out/);
    await harness.closeModels();
  } finally {
    await harness.studio.unmount();
  }
});

/** Studio host for the detail tests: the two images, an optional larger
 *  total, and every capability call recorded. */
function detailApi({ total = assets.length, calls = [], mediaUrls = [] } = {}) {
  return {
    mediaUrl: (id, variant) => {
      mediaUrls.push([id, variant]);
      return PIXEL;
    },
    invokeCapability: async ({ capability, args = [] }) => {
      calls.push({ capability, args });
      if (capability === 'listMediaLanes') return { value: [lane], snapshot: null };
      if (capability === 'listMediaAssets') {
        const images = args[0]?.kind === 'image';
        const rows = images && !args[0]?.offset ? assets : [];
        return { value: { assets: rows, total: images ? total : 0 }, snapshot: null };
      }
      if (capability === 'readMediaAsset') {
        return { value: { base64: PIXEL.split(',')[1], mime: 'image/png' }, snapshot: null };
      }
      if (capability === 'setMediaDefault') return { value: args[0], snapshot: null };
      if (capability === 'deleteMediaAsset') return { value: { id: args[0], deleted: true }, snapshot: null };
      throw new Error(`unexpected capability: ${capability}`);
    },
  };
}

function memoryReferenceStore() {
  const values = new Map();
  return {
    async read(key) {
      return values.get(key);
    },
    async write(key, value) {
      values.set(key, structuredClone(value));
    },
    async remove(key) {
      values.delete(key);
    },
  };
}

async function renderStudio(api, referenceStore) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => {
    root.render(React.createElement(StudioPane, { api, referenceStore }));
    await advance(25);
  });
  return {
    host,
    async unmount() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

const detailPrompt = (host) => host.querySelector('.studio-detail-prompt')?.textContent;
const detailAction = (host, label) =>
  [...host.querySelectorAll('.studio-detail-actions button')].find((button) => button.textContent.includes(label));

test('Studio detail pages with its arrows and a touch swipe, and pulls the next page near the end', async () => {
  window.localStorage.clear();
  const calls = [];
  const studio = await renderStudio(detailApi({ total: 3, calls }), memoryReferenceStore());
  const { host } = studio;
  const nav = (direction) => host.querySelector(`.studio-detail-nav[data-direction="${direction}"]`);
  // jsdom ships no PointerEvent; a MouseEvent carrying the pointer fields
  // React reads drives the same handlers.
  const drag = async (dx, dy, pointerType = 'touch') => {
    const target = host.querySelector('.studio-detail-media-open img');
    const pointer = (type, x, y) => {
      const event = new window.MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y });
      Object.defineProperty(event, 'pointerType', { value: pointerType });
      Object.defineProperty(event, 'pointerId', { value: 7 });
      target.dispatchEvent(event);
    };
    await act(async () => {
      pointer('pointerdown', 200, 200);
      pointer('pointerup', 200 + dx, 200 + dy);
    });
  };

  try {
    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    assert.equal(detailPrompt(host), 'Newer image');
    assert.equal(nav('previous'), null, 'the first asset has nothing before it');
    await act(async () => nav('next').click());
    assert.equal(detailPrompt(host), 'Older image');
    assert.equal(nav('next'), null, 'the last loaded asset has nothing after it');
    await settle();
    assert.ok(
      calls.some(({ capability, args }) => capability === 'listMediaAssets' && args[0]?.offset === 2),
      'paging toward the end of the loaded list requests the next page'
    );

    await drag(40, 0);
    assert.equal(detailPrompt(host), 'Older image', 'a short drag is not a swipe');
    await drag(120, 100);
    assert.equal(detailPrompt(host), 'Older image', 'a mostly vertical drag is not a swipe');
    await drag(120, 0, 'mouse');
    assert.equal(detailPrompt(host), 'Older image', 'a mouse drag never pages');
    await drag(120, 10);
    assert.equal(detailPrompt(host), 'Newer image', 'a rightward swipe pages back');
    await drag(-120, -10);
    assert.equal(detailPrompt(host), 'Older image', 'a leftward swipe pages forward');
  } finally {
    await studio.unmount();
  }
});

test('To video starts a video from the picture as its first frame, on a model that takes pictures', async () => {
  window.localStorage.clear();
  const referenceStore = memoryReferenceStore();
  await writeStudioDraftReferences(
    [
      { base64: 'Zmlyc3Q=', mime: 'image/png' },
      { base64: 'c2Vjb25k', mime: 'image/png' },
    ],
    referenceStore
  );
  const frames = {
    id: 'frames',
    label: 'Frames',
    authType: 'api',
    authProvider: 'google',
    authenticated: true,
    kinds: ['video'],
    image: null,
    video: {
      models: [
        { id: 'text-model', label: 'Text model', controls: {} },
        {
          id: 'clip-model',
          label: 'Clip model',
          controls: { referenceModes: ['first_last_frame'], maxFrames: 2, maxReferences: 2 },
        },
      ],
      defaultModel: 'text-model',
      controls: {},
    },
  };
  const api = detailApi();
  const base = api.invokeCapability;
  api.invokeCapability = async (request) =>
    request.capability === 'listMediaLanes' ? { value: [lane, frames], snapshot: null } : base(request);
  const studio = await renderStudio(api, referenceStore);
  const { host } = studio;
  const frame = (label) => host.querySelector(`[aria-label="Open image · ${label}"] img`)?.getAttribute('src') ?? null;
  try {
    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    await act(async () => detailAction(host, 'To video').click());
    await settle();
    assert.deepEqual([frame('First frame'), frame('Last frame')], [PIXEL, null]);
  } finally {
    await studio.unmount();
  }
});

test('Studio detail reuses a prompt, adds the asset as a reference, and deletes it with an Undo', async () => {
  window.localStorage.clear();
  const calls = [];
  const mediaUrls = [];
  const referenceStore = memoryReferenceStore();
  await writeStudioAssetReferences('asset-older', [{ base64: 'cmVmZXJlbmNl', mime: 'image/png' }], referenceStore);
  const studio = await renderStudio(detailApi({ calls, mediaUrls }), referenceStore);
  const { host } = studio;
  const composer = () => host.querySelector('textarea[aria-label="Generation prompt"]');
  const referenceSources = () =>
    [...host.querySelectorAll('.studio-ref-open img')].map((image) => image.getAttribute('src'));
  const promptTool = (label) =>
    [...host.querySelectorAll('.studio-detail-block-tools button')].find((button) =>
      button.textContent.includes(label)
    );
  const deleted = () =>
    calls.some(({ capability, args }) => capability === 'deleteMediaAsset' && args[0] === 'asset-newer');
  const toasts = [];
  const onToast = (event) => toasts.push(event.detail);
  window.addEventListener(DESKTOP_TOAST_EVENT, onToast);
  const dismissed = [];
  const onDismiss = (event) => dismissed.push(event.detail);
  window.addEventListener(DESKTOP_TOAST_DISMISS_EVENT, onDismiss);
  let mounted = true;

  try {
    await act(async () => host.querySelectorAll('.studio-tile-open')[1].click());
    await act(async () => promptTool('Reuse prompt').click());
    await settle();
    assert.equal(host.querySelector('.studio-detail'), null, 'reuse hands the recipe to the composer and closes');
    assert.equal(composer().value, 'Older image');
    assert.deepEqual(referenceSources(), ['data:image/png;base64,cmVmZXJlbmNl'], 'the recipe brings its references');

    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    await act(async () => detailAction(host, 'As reference').click());
    await settle();
    assert.equal(host.querySelector('.studio-detail'), null);
    assert.deepEqual(
      referenceSources(),
      ['data:image/png;base64,cmVmZXJlbmNl', PIXEL],
      'the asset joins the next run as a reference'
    );
    assert.ok(
      mediaUrls.some(([id, variant]) => id === 'asset-newer' && variant === 'original'),
      'the reference is read from the original'
    );

    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    await act(async () => detailAction(host, 'Delete').click());
    await settle();
    assert.equal(detailPrompt(host), 'Older image', 'deleting the open asset moves the detail on to the next one');
    assert.equal(host.querySelectorAll('.studio-tile-open').length, 1, 'the asset leaves the gallery at once');
    assert.equal(deleted(), false, 'the store keeps it while Undo is offered');
    await act(async () => toasts.at(-1).action.run());
    await settle();
    assert.equal(host.querySelectorAll('.studio-tile-open').length, 2, 'Undo brings it back');

    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    await act(async () => detailAction(host, 'Delete').click());
    await settle();
    mounted = false;
    await studio.unmount();
    await settle();
    assert.equal(deleted(), true, 'leaving the Studio deletes what was still waiting');
    assert.ok(dismissed.includes(toasts.at(-1).id), 'its Undo toast goes with it');
  } finally {
    window.removeEventListener(DESKTOP_TOAST_EVENT, onToast);
    window.removeEventListener(DESKTOP_TOAST_DISMISS_EVENT, onDismiss);
    if (mounted) await studio.unmount();
  }
});

test('Studio select-all covers unloaded pages, so a bulk delete empties the tab', async () => {
  window.localStorage.clear();
  let stored = Array.from({ length: 130 }, (_, index) => ({
    ...assets[0],
    id: `bulk-${index}`,
    prompt: `Bulk ${index}`,
    createdAt: 130 - index,
  }));
  const api = {
    mediaUrl: () => PIXEL,
    invokeCapability: async ({ capability, args = [] }) => {
      if (capability === 'listMediaLanes') return { value: [lane], snapshot: null };
      if (capability === 'listMediaAssets') {
        const rows = stored.filter((asset) => asset.kind === args[0]?.kind);
        const offset = args[0]?.offset || 0;
        return { value: { assets: rows.slice(offset, offset + args[0].limit), total: rows.length }, snapshot: null };
      }
      if (capability === 'readMediaAsset') {
        return { value: { base64: PIXEL.split(',')[1], mime: 'image/png' }, snapshot: null };
      }
      if (capability === 'setMediaDefault') return { value: args[0], snapshot: null };
      if (capability === 'deleteMediaAssets') {
        const filter = args[0];
        const ids = stored
          .filter(
            (asset) => (!filter.kind || asset.kind === filter.kind) && (!filter.ids || filter.ids.includes(asset.id))
          )
          .map((asset) => asset.id);
        if (!filter.dryRun) stored = stored.filter((asset) => !ids.includes(asset.id));
        return { value: { ids }, snapshot: null };
      }
      throw new Error(`unexpected capability: ${capability}`);
    },
  };
  overrideConfirmAction(() => true);
  const studio = await renderStudio(api, memoryReferenceStore());
  const { host } = studio;
  const button = (label) => [...host.querySelectorAll('button')].find((entry) => entry.textContent.trim() === label);
  const tiles = () => host.querySelectorAll('.studio-tile:not(.studio-tile--pending)').length;

  try {
    await settle();
    assert.equal(tiles(), 60, 'the gallery holds only its first page');
    await act(async () => host.querySelector('.studio-select-mode').click());
    await act(async () => button('Select all').click());
    await settle();
    assert.equal(host.querySelector('.studio-selection-count').textContent, '130 selected');
    await act(async () => button('Delete').click());
    await settle(60);
    assert.equal(stored.length, 0, 'every asset in the tab is deleted');
    assert.equal(tiles(), 0, 'no next page refills the grid');
  } finally {
    await studio.unmount();
    overrideConfirmAction(null);
  }
});

test('Studio detail on the web app zooms its picture on tap and saves through the share sheet', async () => {
  window.localStorage.clear();
  const opened = [];
  const shared = [];
  // The relay shim marks a web-app surface before Studio mounts.
  window.mixdogRemoteServer = 'https://relay.test';
  Object.defineProperty(window.navigator, 'canShare', { configurable: true, value: () => true });
  Object.defineProperty(window.navigator, 'share', {
    configurable: true,
    value: async (data) => {
      shared.push(data);
    },
  });
  const api = {
    ...detailApi(),
    openMediaAsset: async (id) => {
      opened.push(id);
    },
  };
  const studio = await renderStudio(api, memoryReferenceStore());
  const { host } = studio;
  const zoomed = () => host.querySelector('.studio-detail')?.getAttribute('data-zoomed');

  try {
    await settle(40);
    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    const media = host.querySelector('.studio-detail-media-open');
    assert.equal(media.getAttribute('aria-label'), 'Zoom in');
    await act(async () => media.click());
    assert.equal(zoomed(), 'true', 'a tap zooms the picture in');
    assert.deepEqual(opened, [], 'nothing opens on the desktop host');
    await act(async () => media.click());
    assert.equal(zoomed(), null, 'a second tap fits it again');
    assert.equal(detailAction(host, 'Open'), undefined, 'the host app is out of reach from the web app');

    assert.equal(detailAction(host, 'Open Folder'), undefined, 'the host folder is out of reach from the web app');
    await act(async () => detailAction(host, 'Save').click());
    await settle();
    assert.equal(shared.length, 1);
    const [file] = shared[0].files;
    assert.equal(file.name, 'mixdog-asset-newer.png');
    assert.equal(file.type, 'image/png');
  } finally {
    await studio.unmount();
    delete window.mixdogRemoteServer;
    delete window.navigator.canShare;
    delete window.navigator.share;
  }
});

test('switching kind keeps attachments, remembers per-kind models across restarts, and holds emptied frame slots', async () => {
  window.localStorage.clear();
  const referenceStore = memoryReferenceStore();
  await writeStudioDraftReferences(
    [
      { base64: btoa('pic-1'), mime: 'image/png' },
      { base64: btoa('pic-2'), mime: 'image/png' },
      { base64: btoa('pic-3'), mime: 'image/png' },
    ],
    referenceStore
  );
  await writeStudioDraftClips(
    [{ kind: 'video', mime: 'video/mp4', name: 'Saved clip', assetId: 'clip-1', seconds: 8 }],
    referenceStore
  );
  writeStudioDraftMetadata({
    kind: 'image',
    laneId: 'multi',
    model: 'img-pro',
    routes: {
      image: { laneId: 'multi', model: 'img-pro' },
      video: { laneId: 'multi', model: 'vid-frames' },
      audio: { laneId: 'multi', model: 'tts-default' },
    },
    options: {
      aspectRatio: 'auto',
      resolution: '',
      size: 'auto',
      quality: 'auto',
      background: 'auto',
      thinking: 'auto',
      audio: 'on',
      duration: 5,
      count: 1,
      referenceMode: '',
      format: '',
      frames: 9,
      search: 'off',
      voice: '',
      videoOperation: '',
    },
    prompt: 'A misty shore',
  });
  const multiLane = {
    id: 'multi',
    label: 'Multi',
    authType: 'api-key',
    authProvider: 'multi',
    authenticated: true,
    kinds: ['image', 'video', 'audio'],
    image: {
      defaultModel: 'img-default',
      controls: { maxReferences: 5 },
      models: [
        { id: 'img-default', label: 'Image Default', controls: { maxReferences: 5 } },
        { id: 'img-pro', label: 'Image Pro', controls: { maxReferences: 5 } },
      ],
    },
    video: {
      defaultModel: 'vid-default',
      controls: {},
      models: [
        { id: 'vid-default', label: 'Video Default', controls: { referenceModes: ['first_last_frame'], maxFrames: 1 } },
        {
          id: 'vid-frames',
          label: 'Video Frames',
          controls: {
            referenceModes: ['first_last_frame', 'm2v'],
            maxFrames: 2,
            maxReferences: 5,
            maxVideoReferences: 2,
          },
        },
      ],
    },
    audio: {
      defaultModel: 'tts-default',
      controls: { maxReferences: 0 },
      models: [{ id: 'tts-default', label: 'TTS Default', controls: { maxReferences: 0 } }],
    },
  };
  const base = detailApi();
  const api = {
    ...base,
    invokeCapability: async (request) =>
      request.capability === 'listMediaLanes' ? { value: [multiLane], snapshot: null } : base.invokeCapability(request),
  };

  const kindButton = (host, label) =>
    [...host.querySelectorAll('.studio-kind button')].find((el) => el.textContent.startsWith(label));
  const wayTab = (host, label) =>
    [...host.querySelectorAll('[role="tab"]')].find((el) => el.textContent.startsWith(label));

  let studio = await renderStudio(api, referenceStore);
  try {
    await settle(30);
    // Image shows all 3 pictures; the video clip stays kept (+1 kept).
    assert.equal(studio.host.querySelectorAll('.studio-ref-open').length, 3);
    assert.ok(studio.host.querySelector('.studio-kept')?.textContent.includes('Kept 1'));
    assert.ok(studio.host.textContent.includes('Image Pro'));

    // Switch to Video -> opens on remembered Video Frames (not Video Default); shows 2 frames + 2 kept (pic-3 + clip-1).
    await act(async () => kindButton(studio.host, 'Video').click());
    await settle(30);
    assert.ok(studio.host.textContent.includes('Video Frames'));
    assert.ok(studio.host.querySelector('.studio-kept')?.textContent.includes('Kept 2'));

    // Removing First leaves First empty & required, Last in place, Generate disabled, and +2 kept unchanged.
    const removeButtons = studio.host.querySelectorAll('.studio-slot .studio-ref-remove');
    await act(async () => removeButtons[0].click());
    await settle(10);
    assert.deepEqual(
      [...studio.host.querySelectorAll('.studio-slot-label')].map((node) => node.textContent),
      ['First frame · Required', 'Last frame']
    );
    assert.equal(studio.host.querySelector('.studio-composer .send-button').disabled, true);
    assert.equal(studio.host.querySelector('.studio-notice').textContent, 'Add the first frame.');

    // Switch to Audio -> shows +3 kept (pic-2, pic-3, clip-1).
    await act(async () => kindButton(studio.host, 'Audio').click());
    await settle(30);
    assert.ok(studio.host.querySelector('.studio-kept')?.textContent.includes('Kept 3'));

    // Switch back to Image -> returns to Image Pro (not Image Default) with pic-2 and pic-3 intact + 1 kept clip.
    await act(async () => kindButton(studio.host, 'Image').click());
    await settle(30);
    assert.ok(studio.host.textContent.includes('Image Pro'));
    assert.equal(studio.host.querySelectorAll('.studio-ref-open').length, 2);
    assert.ok(studio.host.querySelector('.studio-kept')?.textContent.includes('Kept 1'));
  } finally {
    await studio.unmount();
  }

  // Remounting ("restart") restores Image Pro, both pictures, and the persisted video clip.
  studio = await renderStudio(api, referenceStore);
  try {
    await settle(30);
    assert.ok(studio.host.textContent.includes('Image Pro'));
    assert.equal(studio.host.querySelectorAll('.studio-ref-open').length, 2);
    assert.ok(studio.host.querySelector('.studio-kept')?.textContent.includes('Kept 1'));
    await act(async () => kindButton(studio.host, 'Video').click());
    await settle(30);
    assert.ok(studio.host.textContent.includes('Video Frames'));
    // Emptied First frame and kept items survive Image -> Video and restart.
    assert.deepEqual(
      [...studio.host.querySelectorAll('.studio-slot-label')].map((node) => node.textContent),
      ['First frame · Required', 'Last frame']
    );
    await act(async () => wayTab(studio.host, 'Omni reference').click());
    await settle(20);
    assert.ok(
      studio.host.querySelector('[aria-label="Video 1"]'),
      'persisted studio video clip returns across restart'
    );
  } finally {
    await studio.unmount();
  }
});

test('attaching a picture before startup cache hydration finishes merges instead of discarding restored items', async () => {
  window.localStorage.clear();
  const backing = memoryReferenceStore();
  await writeStudioDraftReferences(
    [
      { base64: btoa('cached-1'), mime: 'image/png' },
      { base64: btoa('cached-2'), mime: 'image/png' },
    ],
    backing
  );
  await writeStudioDraftClips(
    [{ kind: 'video', mime: 'video/mp4', name: 'Cached clip', assetId: 'clip-cached' }],
    backing
  );
  let releaseHydration;
  const gate = new Promise((resolve) => {
    releaseHydration = resolve;
  });
  const deferredStore = {
    async read(key) {
      if (key === 'draft:latest' || key === 'draft:clips') await gate;
      return backing.read(key);
    },
    write: (key, value) => backing.write(key, value),
    remove: (key) => backing.remove(key),
  };

  const studio = await renderStudio(detailApi(), deferredStore);
  try {
    await settle(15);
    const input = studio.host.querySelector('input[type="file"]');
    Object.defineProperty(input, 'files', {
      configurable: true,
      value: [new window.File(['early-pic'], 'early.png', { type: 'image/png' })],
    });
    await act(async () => {
      input.dispatchEvent(new window.Event('change', { bubbles: true }));
      await settle(20);
    });
    assert.equal(studio.host.querySelectorAll('.studio-ref-open').length, 1);

    releaseHydration();
    await settle(30);
    assert.equal(
      studio.host.querySelectorAll('.studio-ref-open').length,
      3,
      'user picture and both cached pictures stay'
    );
    assert.ok(studio.host.querySelector('.studio-kept')?.textContent.includes('Kept 1'), 'cached clip is preserved');
  } finally {
    await studio.unmount();
  }
});

test('a failed catalog falls back for display without overwriting the remembered lane/model', async () => {
  window.localStorage.clear();
  const referenceStore = memoryReferenceStore();
  writeStudioDraftMetadata({
    kind: 'image',
    laneId: 'nano-gpt',
    model: 'flux-pro',
    routes: { image: { laneId: 'nano-gpt', model: 'flux-pro' } },
    options: {
      aspectRatio: 'auto',
      resolution: '',
      size: 'auto',
      quality: 'auto',
      background: 'auto',
      thinking: 'auto',
      audio: 'on',
      duration: 5,
      count: 1,
      referenceMode: '',
      format: '',
      frames: 9,
      search: 'off',
      voice: '',
      videoOperation: '',
    },
    prompt: '',
  });
  const base = detailApi();
  const api = {
    ...base,
    invokeCapability: async (request) =>
      request.capability === 'listMediaLanes'
        ? {
            value: [
              lane,
              {
                id: 'nano-gpt',
                label: 'NanoGPT',
                authType: 'api-key',
                authProvider: 'nano-gpt',
                authenticated: true,
                kinds: [],
                supportedKinds: ['image'],
                catalogError: 'Catalog temporarily unavailable',
                image: null,
                video: null,
              },
            ],
            snapshot: null,
          }
        : base.invokeCapability(request),
  };
  const studio = await renderStudio(api, referenceStore);
  try {
    await settle(30);
    assert.ok(studio.host.textContent.includes('Image model'), 'fallback model displays meanwhile');
    const saved = readStudioDraftMetadata();
    assert.deepEqual(saved?.routes?.image, { laneId: 'nano-gpt', model: 'flux-pro' });
  } finally {
    await studio.unmount();
  }
});

test('switching to a model with the same room keeps an emptied slot empty; more room brings the kept item back', async () => {
  window.localStorage.clear();
  writeStudioDraftMetadata({
    kind: 'image',
    laneId: 'multi',
    model: 'img-a',
  });
  const referenceStore = memoryReferenceStore();
  await writeStudioDraftReferences(
    [
      { base64: btoa('ref-1'), mime: 'image/png' },
      { base64: btoa('ref-2'), mime: 'image/png' },
      { base64: btoa('ref-3'), mime: 'image/png' },
    ],
    referenceStore
  );
  const threeModelsLane = {
    id: 'multi',
    label: 'Multi',
    authType: 'api-key',
    authProvider: 'multi',
    authenticated: true,
    kinds: ['image'],
    image: {
      defaultModel: 'img-a',
      controls: { maxReferences: 2 },
      models: [
        { id: 'img-a', label: 'Image Alpha', controls: { maxReferences: 2 } },
        { id: 'img-b', label: 'Image Beta', controls: { maxReferences: 2 } },
        { id: 'img-c', label: 'Image Gamma', controls: { maxReferences: 3 } },
      ],
    },
    video: null,
  };
  const base = detailApi();
  const api = {
    ...base,
    invokeCapability: async (request) =>
      request.capability === 'listMediaLanes'
        ? { value: [threeModelsLane], snapshot: null }
        : base.invokeCapability(request),
  };
  const studio = await renderStudio(api, referenceStore);
  const pickModel = async (currentLabel, nextLabel) => {
    const modelTrigger = [...studio.host.querySelectorAll('button')].find((button) =>
      button.textContent.includes(currentLabel)
    );
    await act(async () => modelTrigger.click());
    await settle(10);
    const option = [...document.querySelectorAll('.model-option-row')].find((el) => el.textContent.includes(nextLabel));
    await act(async () => option.click());
    await settle(20);
  };
  try {
    await settle(30);
    assert.equal(studio.host.querySelectorAll('.studio-ref-open').length, 2);
    assert.ok(studio.host.querySelector('.studio-kept')?.textContent.includes('Kept 1'));

    // Removing one shown item leaves 1 shown and +1 kept (kept does not pop in on removal).
    await act(async () => studio.host.querySelector('.studio-ref-remove').click());
    await settle(10);
    assert.equal(studio.host.querySelectorAll('.studio-ref-open').length, 1);
    assert.ok(studio.host.querySelector('.studio-kept')?.textContent.includes('Kept 1'));

    // Switching to Image Beta (same room: 2) keeps the emptied slot empty.
    await pickModel('Image Alpha', 'Image Beta');
    assert.equal(studio.host.querySelectorAll('.studio-ref-open').length, 1);
    assert.ok(studio.host.querySelector('.studio-kept')?.textContent.includes('Kept 1'));

    // Switching to Image Gamma (more room: 3) brings the kept picture back.
    await pickModel('Image Beta', 'Image Gamma');
    assert.equal(studio.host.querySelectorAll('.studio-ref-open').length, 2);
    assert.equal(studio.host.querySelector('.studio-kept'), null);
  } finally {
    await studio.unmount();
  }
});

test('a slot target applies only to its file picker: a cancelled dialog clears it and paste never consumes it', async () => {
  window.localStorage.clear();
  const referenceStore = memoryReferenceStore();
  await writeStudioDraftReferences(
    [
      { base64: btoa('f-first'), mime: 'image/png' },
      { base64: btoa('f-mid'), mime: 'image/png' },
      { base64: btoa('f-last'), mime: 'image/png' },
    ],
    referenceStore
  );
  writeStudioDraftMetadata({
    kind: 'video',
    laneId: 'multi',
    model: 'vid-5',
    routes: { video: { laneId: 'multi', model: 'vid-5' } },
    options: {
      aspectRatio: 'auto',
      resolution: '',
      size: 'auto',
      quality: 'auto',
      background: 'auto',
      thinking: 'auto',
      audio: 'on',
      duration: 5,
      count: 1,
      referenceMode: 'first_last_frame',
      format: '',
      frames: 9,
      search: 'off',
      voice: '',
      videoOperation: '',
    },
    prompt: '',
  });
  const fiveFrameLane = {
    id: 'multi',
    label: 'Multi',
    authType: 'api-key',
    authProvider: 'multi',
    authenticated: true,
    kinds: ['video'],
    image: null,
    video: {
      defaultModel: 'vid-5',
      controls: { referenceModes: ['first_last_frame'], maxFrames: 5, maxReferences: 5 },
      models: [
        {
          id: 'vid-5',
          label: 'Video Five',
          controls: { referenceModes: ['first_last_frame'], maxFrames: 5, maxReferences: 5 },
        },
      ],
    },
  };
  const base = detailApi();
  const api = {
    ...base,
    invokeCapability: async (request) =>
      request.capability === 'listMediaLanes'
        ? { value: [fiveFrameLane], snapshot: null }
        : base.invokeCapability(request),
  };
  const studio = await renderStudio(api, referenceStore);
  try {
    await settle(30);
    // Remove First and Last, leaving [null, mid, null] with both First and Last required.
    const removes = () => studio.host.querySelectorAll('.studio-slot .studio-ref-remove');
    await act(async () => removes()[0].click());
    await settle(10);
    await act(async () => removes()[1].click());
    await settle(10);
    assert.deepEqual(
      [...studio.host.querySelectorAll('.studio-slot-label')].map((node) => node.textContent),
      ['First frame · Required', 'Keyframe 1', 'Keyframe', 'Last frame · Required']
    );

    // Click Last frame -> cancel dialog -> paste an image: paste must fill First, not the cancelled Last slot.
    const lastEmpty = [...studio.host.querySelectorAll('button.studio-slot')].find((el) =>
      el.textContent.includes('Last frame · Required')
    );
    const input = studio.host.querySelector('input[type="file"]');
    await act(async () => lastEmpty.click());
    await act(async () => input.dispatchEvent(new window.Event('cancel')));

    const textarea = studio.host.querySelector('.studio-composer textarea');
    const paste = new window.Event('paste', { bubbles: true, cancelable: true });
    paste.clipboardData = {
      files: [new window.File(['pasted-img'], 'pasted.png', { type: 'image/png' })],
      items: [],
      getData: () => '',
    };
    await act(async () => {
      textarea.dispatchEvent(paste);
      await settle(20);
    });
    assert.ok(
      studio.host.querySelector('[aria-label="Open image · First frame"]'),
      'pasted image lands in First frame, not the cancelled Last slot'
    );
    assert.ok(
      [...studio.host.querySelectorAll('button.studio-slot')].some((el) =>
        el.textContent.includes('Last frame · Required')
      ),
      'Last frame stays empty after cancelled picker + paste'
    );

    // Also remove First again, click Last, cancel dialog, then trigger a file input change directly:
    // the cancelled target was cleared so the change lands in First, not Last.
    await act(async () => removes()[0].click());
    await settle(10);
    const lastEmptyAgain = [...studio.host.querySelectorAll('button.studio-slot')].find((el) =>
      el.textContent.includes('Last frame · Required')
    );
    await act(async () => lastEmptyAgain.click());
    await act(async () => input.dispatchEvent(new window.Event('cancel')));
    Object.defineProperty(input, 'files', {
      configurable: true,
      value: [new window.File(['later-pick'], 'later.png', { type: 'image/png' })],
    });
    await act(async () => {
      input.dispatchEvent(new window.Event('change', { bubbles: true }));
      await settle(20);
    });
    assert.ok(
      studio.host.querySelector('[aria-label="Open image · First frame"]'),
      'cancelled target is cleared so a subsequent pick does not land in Last'
    );
  } finally {
    await studio.unmount();
  }
});

test('paging in the detail viewer keeps focus on the new picture, or on the viewer for a clip, so Tab stays trapped', async () => {
  clearStudioDraft();
  const mediaLane = {
    ...lane,
    kinds: ['image', 'video'],
    video: {
      models: [{ id: 'video-model', label: 'Video model' }],
      defaultModel: 'video-model',
      controls: { aspectRatio: ['16:9'], duration: [5] },
    },
  };
  const videoAssets = [
    {
      id: 'video-newer',
      kind: 'video',
      lane: 'gemini',
      model: 'video-model',
      prompt: 'Newer clip',
      options: { aspectRatio: '16:9', duration: 5 },
      mime: 'video/mp4',
      bytes: 200,
      createdAt: 4,
    },
    {
      id: 'video-older',
      kind: 'video',
      lane: 'gemini',
      model: 'video-model',
      prompt: 'Older clip',
      options: { aspectRatio: '16:9', duration: 5 },
      mime: 'video/mp4',
      bytes: 200,
      createdAt: 3,
    },
  ];
  const base = detailApi();
  const api = {
    ...base,
    invokeCapability: async (request) => {
      if (request.capability === 'listMediaLanes') return { value: [mediaLane], snapshot: null };
      if (request.capability === 'listMediaAssets') {
        const rows = request.args?.[0]?.offset
          ? []
          : request.args?.[0]?.kind === 'image'
            ? assets
            : request.args?.[0]?.kind === 'video'
              ? videoAssets
              : [];
        return { value: { assets: rows, total: rows.length }, snapshot: null };
      }
      return base.invokeCapability(request);
    },
  };
  const studio = await renderStudio(api, memoryReferenceStore());
  const { host } = studio;
  const dispatchTab = async (shiftKey = false) => {
    const event = new window.KeyboardEvent('keydown', { key: 'Tab', shiftKey, bubbles: true, cancelable: true });
    await act(async () => document.activeElement.dispatchEvent(event));
    return event;
  };
  try {
    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    const viewer = host.querySelector('.studio-detail');
    const firstPicture = host.querySelector('.studio-detail-media-open');
    await pressArrow('ArrowRight', firstPicture);
    assert.equal(detailPrompt(host), 'Older image');
    const secondPicture = host.querySelector('.studio-detail-media-open');
    assert.notEqual(secondPicture, firstPicture);
    assert.equal(document.activeElement, secondPicture, 'focus lands on the new work’s picture');
    assert.ok((await dispatchTab(true)).defaultPrevented, 'Shift+Tab stays inside the modal viewer');
    assert.ok(viewer.contains(document.activeElement));

    await pressArrow('ArrowLeft', secondPicture);
    assert.equal(detailPrompt(host), 'Newer image');
    assert.equal(
      document.activeElement,
      host.querySelector('.studio-detail-media-open'),
      'paging back also keeps focus on the new picture'
    );

    await pressArrow('Escape', viewer);
    const videoTab = [...host.querySelectorAll('.studio-kind button')].find((el) => el.textContent.startsWith('Video'));
    await act(async () => videoTab.click());
    await settle(15);
    await act(async () => host.querySelectorAll('.studio-tile-open')[0].click());
    const clipViewer = host.querySelector('.studio-detail');
    const nextButton = host.querySelector('.studio-detail-nav[data-direction="next"]');
    assert.ok(nextButton);
    await pressArrow('ArrowRight', nextButton);
    assert.equal(detailPrompt(host), 'Older clip');
    assert.equal(host.querySelector('.studio-detail-media-open'), null);
    assert.equal(document.activeElement, clipViewer, 'for a clip, dropped focus lands on the viewer itself');
    assert.ok((await dispatchTab(true)).defaultPrevented, 'Tab stays trapped in the clip viewer');
    assert.ok(clipViewer.contains(document.activeElement));
  } finally {
    await studio.unmount();
    clearStudioDraft();
  }
});

test('in All, retrying a failed board run scrolls its new tile into view', async () => {
  clearStudioDraft();
  writeStudioDraftMetadata({
    kind: 'image',
    laneId: 'gemini',
    model: 'image-model',
    routes: { image: { laneId: 'gemini', model: 'image-model' } },
    options: {
      aspectRatio: '1:1',
      resolution: '',
      size: 'auto',
      quality: 'auto',
      background: 'auto',
      thinking: 'auto',
      audio: 'on',
      duration: 5,
      count: 1,
      referenceMode: '',
      format: '',
      frames: 9,
      search: 'off',
      voice: '',
      videoOperation: '',
    },
    prompt: 'Board sunset',
  });
  const { openStudioBoard } = await import('./studio-boards.ts');
  const started = [];
  const base = detailApi();
  const api = {
    ...base,
    invokeCapability: async (request) => {
      if (request.capability === 'listMediaBoards') {
        return {
          value: { total: assets.length, boards: [{ id: 'b-trips', name: 'Trips', createdAt: 1, count: 0 }] },
          snapshot: null,
        };
      }
      if (request.capability === 'listMediaAssets') {
        if (request.args?.[0]?.boardId) return { value: { assets: [], total: 0 }, snapshot: null };
        return base.invokeCapability(request);
      }
      if (request.capability === 'startMediaJob') {
        const arg = request.args[0];
        started.push(arg);
        const first = started.length === 1;
        return {
          value: {
            id: first ? 'failed-board-job' : 'retried-board-job',
            status: first ? 'failed' : 'running',
            kind: 'image',
            lane: 'gemini',
            model: 'image-model',
            prompt: arg.prompt,
            options: arg.options,
            progress: 0,
            assetId: null,
            error: first ? 'Temporary failure' : null,
            boardId: arg.boardId,
          },
          snapshot: null,
        };
      }
      if (request.capability === 'getMediaJob') return { value: null, snapshot: null };
      return base.invokeCapability(request);
    },
  };
  const originalRect = dom.window.HTMLElement.prototype.getBoundingClientRect;
  const studio = await renderStudio(api, memoryReferenceStore());
  const { host } = studio;
  try {
    await settle(25);
    await act(async () => {
      openStudioBoard('b-trips');
    });
    await settle(20);

    await act(async () => host.querySelector('.send-button').click());
    await settle(15);
    assert.equal(started.length, 1, 'Generate queues the board run');
    assert.equal(started[0].boardId, 'b-trips');

    await act(async () => {
      openStudioBoard('');
    });
    await settle(20);
    const failedTile = host.querySelector('.studio-tile--failed[data-studio-asset-id="failed-board-job"]');
    assert.ok(failedTile, 'failed board run is listed in All');
    const retryButton = [...failedTile.querySelectorAll('button')].find(
      (button) => button.textContent.trim() === 'Retry'
    );
    assert.ok(retryButton);

    const results = host.querySelector('.studio-results');
    results.scrollTop = 500;
    const makeRect = (top, bottom) => ({
      top,
      bottom,
      left: 0,
      right: 400,
      width: 400,
      height: bottom - top,
      x: 0,
      y: top,
      toJSON() {},
    });
    dom.window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
      if (this === results) return makeRect(100, 400);
      if (this.dataset?.studioAssetId === 'retried-board-job') return makeRect(-200, -50);
      return originalRect.call(this);
    };

    await act(async () => retryButton.click());
    await settle(20);
    assert.equal(started[1]?.boardId, 'b-trips', 'retried run still targets its board');
    assert.ok(host.querySelector('.studio-tile[data-studio-asset-id="retried-board-job"]'));
    assert.equal(results.scrollTop, 160, 'All scrolls the board-targeted run into view');
  } finally {
    dom.window.HTMLElement.prototype.getBoundingClientRect = originalRect;
    await studio.unmount();
    openStudioBoard('');
    clearStudioDraft();
  }
});

test('opening a board shows the loading spinner until its first page read finishes', async () => {
  clearStudioDraft();
  const { openStudioBoard } = await import('./studio-boards.ts');
  const pendingBoardReads = [];
  const base = detailApi();
  const api = {
    ...base,
    invokeCapability: async (request) => {
      if (request.capability === 'listMediaBoards') {
        return {
          value: { total: assets.length, boards: [{ id: 'b-trips', name: 'Trips', createdAt: 1, count: 2 }] },
          snapshot: null,
        };
      }
      if (request.capability === 'listMediaAssets' && request.args?.[0]?.boardId === 'b-trips') {
        return new Promise((resolve) => {
          pendingBoardReads.push(() => resolve({ value: { assets: [], total: 0 }, snapshot: null }));
        });
      }
      return base.invokeCapability(request);
    },
  };
  const studio = await renderStudio(api, memoryReferenceStore());
  const { host } = studio;
  try {
    await settle(25);
    assert.equal(host.querySelectorAll('.studio-tile-open').length, 2);

    await act(async () => {
      openStudioBoard('b-trips');
      await Promise.resolve();
    });
    assert.ok(pendingBoardReads.length > 0, 'opening the board starts reading its first page');
    assert.ok(
      host.querySelector('.studio-blank[role="status"][aria-label="Loading…"] .studio-spinner'),
      'shows the loading spinner while the board read is in flight'
    );
    assert.equal(host.querySelector('.studio-blank--board'), null);
    assert.doesNotMatch(host.textContent, /No images in|is empty/);

    await act(async () => {
      while (pendingBoardReads.length) pendingBoardReads.shift()();
      await Promise.resolve();
    });
    await settle(15);
    assert.equal(host.querySelector('.studio-blank[role="status"]'), null, 'spinner clears when the read finishes');
    assert.equal(host.querySelector('.studio-blank--board strong')?.textContent, 'No images in “Trips” yet');
  } finally {
    while (pendingBoardReads.length) pendingBoardReads.shift()();
    await studio.unmount();
    openStudioBoard('');
  }
});

test('dragging mixed [video, png] and [png, video] onto a full image-only slot both offer Replace', async () => {
  clearStudioDraft();
  writeStudioDraftMetadata({
    kind: 'image',
    laneId: 'gemini',
    model: 'image-model',
  });
  const referenceStore = memoryReferenceStore();
  await writeStudioDraftReferences([{ base64: btoa('held-img'), mime: 'image/png' }], referenceStore);
  const oneImageLane = {
    ...lane,
    image: {
      models: [{ id: 'image-model', label: 'Image model', controls: { aspectRatio: ['1:1'], maxReferences: 1 } }],
      defaultModel: 'image-model',
      controls: { aspectRatio: ['1:1'], maxReferences: 1 },
    },
    video: null,
  };
  const base = detailApi();
  const api = {
    ...base,
    invokeCapability: async (request) =>
      request.capability === 'listMediaLanes'
        ? { value: [oneImageLane], snapshot: null }
        : base.invokeCapability(request),
  };
  const studio = await renderStudio(api, referenceStore);
  const { host } = studio;
  const dragMixedOverFilledSlot = async (mimes) => {
    const slot = host.querySelector('.studio-ref');
    const target = slot.querySelector('.studio-ref-open');
    const dataTransfer = {
      types: ['Files'],
      items: mimes.map((type) => ({ kind: 'file', type })),
      files: [],
      dropEffect: 'none',
      effectAllowed: 'all',
      getData: () => '',
      setData() {},
      clearData() {},
      setDragImage() {},
    };
    const event = new window.Event('dragover', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'dataTransfer', { value: dataTransfer });
    await act(async () => {
      target.dispatchEvent(event);
    });
    return { event, dataTransfer, text: slot.textContent };
  };
  const endDrag = () =>
    act(async () => {
      window.dispatchEvent(new window.Event('dragend', { bubbles: true }));
    });
  try {
    await settle(30);
    assert.equal(host.querySelectorAll('.studio-ref-open').length, 1);

    const videoFirst = await dragMixedOverFilledSlot(['video/mp4', 'image/png']);
    assert.equal(videoFirst.event.defaultPrevented, true, '[video, png] is accepted on the filled slot');
    assert.equal(videoFirst.dataTransfer.dropEffect, 'copy');
    assert.ok(videoFirst.text.includes('Replace'), '[video, png] offers Replace on the filled slot');
    await endDrag();

    const imageFirst = await dragMixedOverFilledSlot(['image/png', 'video/mp4']);
    assert.equal(imageFirst.event.defaultPrevented, true, '[png, video] is accepted on the filled slot');
    assert.equal(imageFirst.dataTransfer.dropEffect, 'copy');
    assert.ok(imageFirst.text.includes('Replace'), '[png, video] offers Replace on the filled slot');
    await endDrag();
  } finally {
    await studio.unmount();
  }
});

test('canceling an already-submitted generation keeps its running tile and tells the user it will be charged', async () => {
  clearStudioDraft();
  writeStudioDraftMetadata({
    kind: 'image',
    laneId: 'gemini',
    model: 'image-model',
    options: { aspectRatio: '1:1' },
    prompt: 'Submitted prompt',
  });
  const referenceStore = memoryReferenceStore();
  const base = detailApi();
  let cancelAnswer = { id: 'submitted-job', canceled: false, alreadySubmitted: true };
  const canceledIds = [];
  const api = {
    ...base,
    invokeCapability: async (request) => {
      if (request.capability === 'startMediaJob') {
        return {
          value: {
            id: 'submitted-job',
            status: 'running',
            kind: 'image',
            lane: 'gemini',
            model: 'image-model',
            prompt: 'Submitted prompt',
            options: { aspectRatio: '1:1' },
            progress: 42,
            assetId: null,
            error: null,
          },
          snapshot: null,
        };
      }
      if (request.capability === 'cancelMediaJob') {
        canceledIds.push(request.args[0]);
        return { value: cancelAnswer, snapshot: null };
      }
      return base.invokeCapability(request);
    },
  };
  const studio = await renderStudio(api, referenceStore);
  const { host } = studio;
  try {
    await settle(30);
    await act(async () => {
      host.querySelector('.send-button').click();
    });
    await settle(30);

    const pendingTile = () => host.querySelector('.studio-tile--pending[data-studio-asset-id="submitted-job"]');
    assert.ok(pendingTile(), 'running tile appears after Generate');

    const cancelButton = pendingTile().querySelector('button[aria-label="Cancel generation"]');
    await act(async () => {
      cancelButton.click();
    });
    await settle(20);

    assert.deepEqual(canceledIds, ['submitted-job']);
    assert.ok(pendingTile(), 'already-submitted generation tile must stay visible after cancel');
    assert.match(
      host.querySelector('.studio-notice[data-tone="danger"]')?.textContent ?? '',
      /Could not cancel — this generation was already submitted and will be charged\./
    );

    // A normal cancel still removes the pending tile.
    cancelAnswer = { id: 'submitted-job', canceled: true };
    await act(async () => {
      pendingTile().querySelector('button[aria-label="Cancel generation"]').click();
    });
    await settle(20);
    assert.equal(pendingTile(), null, 'ordinary cancel removes the pending tile');
  } finally {
    await studio.unmount();
  }
});

test('a kept expand result with a warning shows that doubt on its gallery tile and in the detail view', async () => {
  clearStudioDraft();
  const referenceStore = memoryReferenceStore();
  const expandWarning = 'The expanded border may still contain unfilled magenta marker pixels.';
  const warnedAssets = [
    {
      ...assets[0],
      id: 'asset-warned',
      prompt: 'Expanded landscape',
      warning: expandWarning,
    },
    {
      ...assets[1],
      id: 'asset-clean',
      prompt: 'Clean landscape',
    },
  ];
  const base = detailApi();
  const api = {
    ...base,
    invokeCapability: async (request) => {
      if (request.capability === 'listMediaAssets') {
        return { value: { assets: warnedAssets, total: warnedAssets.length }, snapshot: null };
      }
      return base.invokeCapability(request);
    },
  };
  const studio = await renderStudio(api, referenceStore);
  const { host } = studio;
  try {
    await settle(30);
    const warnedTile = host.querySelector('.studio-tile[data-studio-asset-id="asset-warned"]');
    const cleanTile = host.querySelector('.studio-tile[data-studio-asset-id="asset-clean"]');
    assert.ok(warnedTile, 'warned asset tile renders in gallery');
    assert.ok(cleanTile, 'clean asset tile renders in gallery');

    const tileWarning = warnedTile.querySelector('.studio-tile-warning');
    assert.ok(tileWarning, 'warned gallery tile shows a warning badge');
    assert.equal(tileWarning.getAttribute('data-tooltip'), expandWarning);
    assert.equal(tileWarning.getAttribute('title'), null, 'tile warning omits native title to avoid double tooltips');
    assert.equal(tileWarning.getAttribute('aria-label'), `Warning: ${expandWarning}`);
    assert.equal(cleanTile.querySelector('.studio-tile-warning'), null, 'clean gallery tile shows no warning');

    await act(async () => {
      warnedTile.querySelector('.studio-tile-open').click();
    });
    await settle(20);
    const detailWarning = host.querySelector('.studio-detail-block--warning');
    assert.ok(detailWarning, 'detail viewer shows the warning block for a warned asset');
    assert.ok(detailWarning.textContent.includes(expandWarning), 'detail warning displays the exact warning text');

    // Paging to the clean asset removes the warning block.
    await act(async () => {
      host.querySelector('.studio-detail-nav[data-direction="next"]').click();
    });
    await settle(20);
    assert.equal(host.querySelector('.studio-detail-block--warning'), null, 'clean asset detail hides the warning');
  } finally {
    await studio.unmount();
  }
});
