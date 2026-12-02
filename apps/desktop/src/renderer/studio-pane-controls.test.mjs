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
const { StudioSelectionBar } = await import('./studio-cleanup.tsx');
const { groupStudioGalleryAssets } = await import('./studio-pane-layout.ts');
const { createStudioMediaActions } = await import('./studio-pane-media-actions.ts');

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
    fullUrls: {},
    localTransport: true,
    setCopiedAssetId: (value) => copiedStates.push(value),
    setError: () => {},
    setFullUrls: () => {},
    setHoverId: () => {},
  });

  try {
    // 1. Missing clipboard API: must NOT mark Copied, must tell the user it failed.
    Object.defineProperty(window.navigator, 'clipboard', { configurable: true, value: undefined });
    await actions.copyPrompt(asset);
    assert.equal(copiedStates.includes(asset.id), false, 'missing clipboard must not set Copied');
    assert.equal(toasts.at(-1)?.tone, 'error');
    assert.equal(toasts.at(-1)?.text, "Couldn't copy the prompt.");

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
    assert.equal(toasts.at(-1)?.text, "Couldn't copy the prompt.");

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
    fullUrls: {},
    localTransport: true,
    setCopiedAssetId,
    setError: () => {},
    setFullUrls: () => {},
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
