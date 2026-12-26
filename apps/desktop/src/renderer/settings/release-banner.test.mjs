import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, { expose: ['navigator', 'Element', 'HTMLElement', 'Node'] });
const { createRoot } = await import('react-dom/client');
const { ReleaseBanner } = await import('./ReleaseBanner.tsx');

test.after(() => window.close());

test('the card of a version that only mends is told by its number and leads to its notes', async (t) => {
  const calls = [];
  const container = document.body.appendChild(document.createElement('div'));
  const root = createRoot(container);
  t.after(() => act(async () => root.unmount()));
  await act(async () =>
    root.render(
      React.createElement(ReleaseBanner, {
        release: { version: 'v4.1.1', date: '2026-10-12', body: '- notes', items: [] },
        onNotes: () => calls.push('notes'),
        onClose: () => calls.push('close'),
      })
    )
  );
  const card = container.querySelector('.release-banner');
  assert.equal(card.getAttribute('role'), 'status');
  assert.equal(card.getAttribute('aria-label'), 'Update 4.1.1');
  const buttons = [...card.querySelectorAll('button')];
  assert.deepEqual(
    buttons.map((button) => button.getAttribute('aria-label') ?? button.textContent),
    ['See all of 4.1.1', 'Close']
  );
  for (const button of buttons) await act(async () => button.click());
  assert.deepEqual(calls, ['notes', 'close']);
});
