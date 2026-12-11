import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

installTestDom(null);
const { useStudioPrice } = await import('./studio-price.ts');

const lane = {
  id: 'dreamina',
  label: 'Dreamina',
  authType: 'connector',
  authProvider: 'dreamina',
  authenticated: true,
  kinds: ['image'],
};

test('a price named before shows at once for the same request, and what it is asked again replaces it', async () => {
  const asks = [];
  const api = {
    invokeCapability: ({ capability, args = [] }) => {
      assert.equal(capability, 'getMediaPrice');
      return new Promise((resolve) => {
        asks.push({ options: args[0].options, answer: (credits) => resolve({ value: { credits }, snapshot: null }) });
      });
    },
  };
  let shown = null;
  function Credits({ options }) {
    shown = useStudioPrice({
      api,
      lane,
      kind: 'image',
      model: 'gpt-image-2.5',
      options,
      prompt: 'A red ball on a lawn',
      references: [],
      clips: [],
    });
    return null;
  }
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const low = { aspectRatio: '1:1', resolution: '1K', quality: 'low' };
  const high = { ...low, quality: 'high' };
  const show = (options) => act(async () => root.render(React.createElement(Credits, { options })));
  const answer = async (credits) => {
    await waitFor(() => asks.length > 0);
    const ask = asks.shift();
    await act(async () => ask.answer(credits));
    await waitFor(() => shown.credits === credits && !shown.pending);
  };
  try {
    await show(low);
    assert.equal(shown.pending, true, 'a price never named is being checked');
    await answer(6);
    await show(high);
    assert.equal(shown.pending, true);
    await answer(17);
    await show(low);
    assert.deepEqual(
      [shown.credits, shown.pending],
      [6, false],
      'the price named before shows at once, with no check in between'
    );
    await answer(8);
    assert.equal(shown.credits, 8, 'the price Dreamina names now replaces the one it named before');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('a hung price check ends in a retryable timeout instead of spinning forever', async () => {
  let timedOutAnswer = null;
  let calls = 0;
  const api = {
    invokeCapability: ({ capability }) => {
      assert.equal(capability, 'getMediaPrice');
      calls += 1;
      if (calls === 1) {
        return new Promise((resolve) => {
          timedOutAnswer = (credits) => resolve({ value: { credits }, snapshot: null });
        });
      }
      return Promise.resolve({ value: { credits: 12 }, snapshot: null });
    },
  };
  let shown = null;
  function Credits() {
    shown = useStudioPrice({
      api,
      lane,
      kind: 'image',
      model: 'timeout-model',
      options: { aspectRatio: '16:9', resolution: '2K' },
      prompt: 'A sailboat',
      references: [],
      clips: [],
      timeoutMs: 60,
    });
    return null;
  }
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Credits)));
    assert.equal(shown.pending, true);
    await waitFor(() => !shown.pending && Boolean(shown.error));
    assert.equal(shown.credits, null);
    assert.equal(typeof shown.recheck, 'function');

    // Rechecking starts a fresh request that settles normally.
    await act(async () => shown.recheck());
    await waitFor(() => shown.credits === 12 && !shown.pending && !shown.error);
    assert.equal(calls, 2);

    // A late reply to the timed-out call arriving AFTER a successful retry must not poison the cached price.
    await act(async () => timedOutAnswer(99));
    assert.equal(shown.credits, 12);
    // Remounting the same selection shows the valid cached 12 immediately, never 99.
    await act(async () => root.render(null));
    await act(async () => root.render(React.createElement(Credits)));
    assert.equal(shown.credits, 12);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('readCapabilities error code MEDIA_PRICE_TIMEOUT is preserved and localized in useStudioPrice', async () => {
  const api = {
    readCapabilities: async (requests) => {
      assert.equal(requests[0].capability, 'getMediaPrice');
      return [{ ok: false, error: 'raw backend timeout', code: 'MEDIA_PRICE_TIMEOUT' }];
    },
  };
  let shown = null;
  function Credits() {
    shown = useStudioPrice({
      api,
      lane,
      kind: 'image',
      model: 'read-cap-timeout-model',
      options: { aspectRatio: '1:1', resolution: '1K' },
      prompt: 'A boat',
      references: [],
      clips: [],
    });
    return null;
  }
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Credits)));
    await waitFor(() => !shown.pending && Boolean(shown.error));
    assert.equal(shown.error, 'The request timed out. Try again.');
    assert.equal(typeof shown.recheck, 'function');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});

test('default price timeout stays above the core 50s sequential resolve+quote total and still ends a stalled spinner', async () => {
  const realSetTimeout = window.setTimeout;
  const realClearTimeout = window.clearTimeout;
  let now = 0;
  let nextId = 1;
  const timers = new Map();
  window.setTimeout = (fn, delay = 0) => {
    const id = nextId++;
    timers.set(id, { at: now + Math.max(0, Number(delay) || 0), fn });
    return id;
  };
  window.clearTimeout = (id) => {
    timers.delete(id);
  };
  const advance = async (ms) => {
    const target = now + ms;
    while (true) {
      let earliestId = null;
      let earliest = null;
      for (const [id, entry] of timers) {
        if (entry.at <= target && (earliest === null || entry.at < earliest.at)) {
          earliestId = id;
          earliest = entry;
        }
      }
      if (earliestId === null) break;
      timers.delete(earliestId);
      now = earliest.at;
      await act(async () => {
        earliest.fn();
      });
    }
    now = target;
  };

  const pending = [];
  const api = {
    invokeCapability: ({ capability }) => {
      assert.equal(capability, 'getMediaPrice');
      return new Promise((resolve) => {
        pending.push((credits) => resolve({ value: { credits }, snapshot: null }));
      });
    },
  };
  let shown = null;
  function Credits({ model }) {
    shown = useStudioPrice({
      api,
      lane,
      kind: 'image',
      model,
      options: { aspectRatio: '16:9', resolution: '2K' },
      prompt: 'A lighthouse',
      references: [],
      clips: [],
    });
    return null;
  }
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    // 1. A slow core answer arriving at 45s (between old 30s and core's 50s sequential total)
    //    must still commit and be cached instead of timing out and discarding the answer.
    await act(async () => root.render(React.createElement(Credits, { model: 'slow-core-price-model' })));
    assert.equal(shown.pending, true);
    await advance(250);
    assert.equal(pending.length, 1);
    await advance(45_000);
    assert.equal(shown.pending, true, 'renderer must not expire before the core 50s resolve+quote budget');
    assert.equal(shown.error, '');

    const answer = pending.shift();
    await act(async () => answer(14));
    assert.equal(shown.credits, 14);
    assert.equal(shown.pending, false);
    assert.equal(shown.error, '');

    // Remounting the same selection shows the saved 14 immediately, proving the 45s reply was cached.
    await act(async () => root.render(null));
    await act(async () => root.render(React.createElement(Credits, { model: 'slow-core-price-model' })));
    assert.equal(shown.credits, 14);
    assert.equal(shown.pending, false);

    // 2. A genuinely stalled IPC call stays pending through 50s and still ends the spinner at 55s.
    await act(async () => root.render(React.createElement(Credits, { model: 'stalled-ipc-price-model' })));
    await advance(250);
    assert.equal(pending.length, 1);
    await advance(50_000);
    assert.equal(shown.pending, true, 'renderer safety net must not fire at or before 50s');
    await advance(5_000);
    assert.equal(shown.pending, false, 'spinner must still end after the 55s safety net');
    assert.equal(shown.error, 'The request timed out. Try again.');
    assert.equal(typeof shown.recheck, 'function');
  } finally {
    await act(async () => root.unmount());
    host.remove();
    window.setTimeout = realSetTimeout;
    window.clearTimeout = realClearTimeout;
  }
});

test('a transparent picture costs a cutout only on a model that cuts it out once made', async () => {
  const api = { invokeCapability: () => Promise.resolve({ value: { credits: 6 }, snapshot: null }) };
  const models = [
    { id: 'cut', label: 'Cut', controls: { background: ['auto', 'transparent'], backgroundByCutout: true } },
    { id: 'own', label: 'Own', controls: { background: ['auto', 'opaque', 'transparent'] } },
  ];
  const withModels = { ...lane, image: { defaultModel: 'cut', models } };
  let shown = null;
  function Credits({ model }) {
    shown = useStudioPrice({
      api,
      lane: withModels,
      kind: 'image',
      model,
      options: { background: 'transparent' },
      prompt: 'A red ball',
      references: [],
      clips: [],
    });
    return null;
  }
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Credits, { model: 'cut' })));
    assert.equal(shown.cutout, true, 'the cutout follows the generation and costs extra');
    await act(async () => root.render(React.createElement(Credits, { model: 'own' })));
    assert.notEqual(shown.cutout, true, 'the model makes its own transparent background');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
