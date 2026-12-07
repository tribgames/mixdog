import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const { ComposerQueueTray } = await import('./composer-queue-tray.tsx');

const held = (id, entry = {}) => ({
  kind: 'user',
  id,
  text: `message ${id}`,
  steer: 'held',
  queueEntry: { id, text: `message ${id}`, priority: 'later', ...entry },
});

test('a held message whose delivery was not confirmed says so; one without the flag does not', async (t) => {
  const { document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'Event'],
    rootId: 'root',
  });
  const note = 'Delivery not confirmed. Not sent again.';
  await act(async () =>
    root.render(React.createElement(ComposerQueueTray, { items: [held('u1', { deliveryUncertain: true })] }))
  );
  assert.equal(document.querySelector('.composer-queue-row')?.textContent, `message u1${note}`);
  await act(async () => root.render(React.createElement(ComposerQueueTray, { items: [held('h1')] })));
  assert.equal(document.querySelector('.composer-queue-row')?.textContent, 'message h1');
});
