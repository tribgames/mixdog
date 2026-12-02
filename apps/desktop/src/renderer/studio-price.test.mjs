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
