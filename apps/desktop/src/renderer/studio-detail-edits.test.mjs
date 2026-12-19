import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null);
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
// React decides at load whether the DOM has input events, so it loads after the DOM is in place.
const { createRoot } = await import('react-dom/client');
const { StudioDetailEdits, StudioDetailImageEdits } = await import('./studio-detail-edits.tsx');

async function mount(element) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(element));
  return {
    host,
    rerender: (next) => act(async () => root.render(next)),
    unmount: async () => {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

async function pick(host, label, text) {
  await act(async () => host.querySelector(`button[aria-label="${label}"]`).click());
  const option = [...document.querySelectorAll('[role="option"]')].find((entry) => entry.textContent.trim() === text);
  assert.ok(option, `${label} offers ${text}`);
  await act(async () => option.click());
}

test('a Dreamina upscale offers its plain upscale and sends the upscale model or detail picked', async () => {
  const engine = {
    lane: 'dreamina',
    laneLabel: 'Dreamina',
    connector: true,
    model: 'seedream_4.5',
    label: 'Seedream 4.5',
    edits: {
      cutout: {},
      upscale: {
        resolutions: ['2K', '4K'],
        modes: ['normal', 'pro'],
        detail: { min: 1, max: 100, default: 50 },
        models: ['image_upscale_paz'],
      },
    },
  };
  const edits = [];
  const view = await mount(
    React.createElement(StudioDetailImageEdits, {
      asset: { id: 'picture', kind: 'image' },
      engines: [engine],
      engine,
      creditLimit: 100,
      onEdit: (_asset, edit) => edits.push(edit),
      onPaint() {},
      onPickEditEngine() {},
    })
  );
  try {
    await pick(view.host, 'Upscale', 'Standard');
    await pick(view.host, 'Upscale', '4K');
    const detail = view.host.querySelector('.studio-detail-edit-detail input');
    assert.equal(detail.value, '50', 'the strength starts where the CLI puts it');
    await act(async () => {
      const setValue = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
      setValue.call(detail, '70');
      detail.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
    await pick(view.host, 'Upscale', '2K');
    await pick(view.host, 'Model', 'image_upscale_paz');
    assert.equal(detail.disabled, true, 'a named upscale model takes no detail strength');
    await pick(view.host, 'Upscale', '4K');
    assert.deepEqual(edits, [
      { id: 'upscale', mode: 'normal' },
      { id: 'upscale', resolution: '4K' },
      { id: 'upscale', resolution: '2K', detail: 70 },
      { id: 'upscale', resolution: '4K', upscaleModel: 'image_upscale_paz' },
    ]);
  } finally {
    await view.unmount();
  }
});

test('an upscale setting picked on Dreamina is not sent by the engine picked after it', async () => {
  const dreamina = {
    lane: 'dreamina',
    laneLabel: 'Dreamina',
    connector: true,
    model: 'seedream_4.5',
    label: 'Seedream 4.5',
    edits: { upscale: { resolutions: ['2K', '4K'], modes: ['normal', 'pro'], models: ['image_upscale_paz'] } },
  };
  const other = {
    lane: 'studio-y',
    laneLabel: 'Studio Y',
    model: 'img-y',
    label: 'Img Y',
    edits: { upscale: { resolutions: ['2K', '4K'] } },
  };
  const edits = [];
  const props = (engine) => ({
    asset: { id: 'picture', kind: 'image' },
    engines: [dreamina, other],
    engine,
    creditLimit: null,
    onEdit: (_asset, edit) => edits.push(edit),
    onPaint() {},
    onPickEngine() {},
  });
  const view = await mount(React.createElement(StudioDetailImageEdits, props(dreamina)));
  try {
    await pick(view.host, 'Model', 'image_upscale_paz');
    await view.rerender(React.createElement(StudioDetailImageEdits, props(other)));
    await pick(view.host, 'Upscale', '4K');
    assert.deepEqual(edits, [{ id: 'upscale', resolution: '4K' }]);
  } finally {
    await view.unmount();
  }
});

test("a video's reworks offer what the installed CLI accepts, and an upscale runs on the model picked", async () => {
  const runs = [];
  const view = await mount(
    React.createElement(StudioDetailEdits, {
      asset: { id: 'clip', kind: 'video' },
      creditLimit: 100,
      reworks: [
        { model: 'edit:upscale', resolution: ['2K', '4K'], upscaleModel: ['video_upscale_paz'] },
        { model: 'edit:interpolate', fps: ['30', '60'] },
      ],
      onEdit: (_asset, model, options) => runs.push({ model, options }),
    })
  );
  try {
    assert.equal(view.host.textContent.includes('Depth video'), false, 'a rework the CLI does not run is not offered');
    await pick(view.host, 'Model', 'video_upscale_paz');
    const sizes = [...view.host.querySelectorAll('.studio-detail-edit-sizes button')];
    await act(async () => sizes.find((button) => button.textContent === '4K').click());
    assert.deepEqual(runs, [
      { model: 'edit:upscale', options: { resolution: '4K', upscaleModel: 'video_upscale_paz' } },
    ]);
  } finally {
    await view.unmount();
  }
});
