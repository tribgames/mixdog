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
