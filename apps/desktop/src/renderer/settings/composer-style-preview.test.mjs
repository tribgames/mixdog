// Settings → Display → Composer: hovering a style redraws only the preview,
// pressing it applies the style, like Settings → Theme.
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Node', 'HTMLElement', 'Event', 'PointerEvent', 'navigator'],
});
after(restore);

const { createRoot } = await import('react-dom/client');
const { ComposerStyleGroup } = await import('./composer-style-preview.tsx');
const { getComposerStyle, setComposerStyle } = await import('../composer-style-preference.ts');

test('composer style: hover previews a style, a press applies it', async () => {
  setComposerStyle('basic');
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(ComposerStyleGroup, { pending: null })));
  const preview = () => host.querySelector('.csp');
  const button = (value) => host.querySelector(`.skin-seg button[data-value="${value}"]`);
  assert.equal(preview().dataset.style, 'basic');

  await act(async () => button('detail').dispatchEvent(new window.Event('pointerover', { bubbles: true })));
  await act(async () => button('detail').focus());
  assert.equal(preview().dataset.style, 'detail', 'the preview follows the focused style');
  assert.equal(getComposerStyle(), 'basic', 'nothing applied yet');
  assert.ok(host.querySelector('.csp-route'), 'detail shows the workflow and delegation sample');
  // The sample readout is the composer's own: worded on the PC's one-line bar,
  // the icon form on the phone's line beside the route label.
  assert.equal(
    host.querySelector('.csp-pc .csp-usage').textContent,
    '27.4M tokens·87 tok/s·Cache hit 98.1%',
    'the PC line words the readout as the composer does'
  );
  assert.equal(host.querySelector('.csp-phone .csp-usage').textContent, '27.4M87/s98.1%');
  assert.equal(host.querySelectorAll('.csp-phone .csp-usage svg').length, 3, 'each phone item has its icon');

  await act(async () => button('detail').blur());
  assert.equal(preview().dataset.style, 'basic', 'leaving restores the applied style');

  await act(async () => button('simple').click());
  assert.equal(getComposerStyle(), 'simple');
  assert.equal(preview().dataset.style, 'simple');
  assert.ok(host.querySelector('.csp-pc .csp-bar'), 'simple draws the PC as the one-line bar');
  assert.equal(host.querySelector('.csp-pc .csp-card'), null);
  assert.ok(host.querySelector('.csp-pc .csp-line .csp-model'), 'with the model on the line under it');
  assert.equal(host.querySelector('.csp-usage'), null, 'and no usage readout');
  await act(async () => root.unmount());
  setComposerStyle('basic');
});

// Hovering Simple used to shrink the preview, moving the style control out from
// under the pointer: hover cleared, the preview grew back, and it looped.
test('composer style: the room the preview takes does not depend on the previewed style', async () => {
  setComposerStyle('basic');
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(ComposerStyleGroup, { pending: null })));
  const button = (value) => host.querySelector(`.skin-seg button[data-value="${value}"]`);
  // jsdom has no layout, so compare what reserves height: each frame's blocks.
  const reserved = () =>
    [...host.querySelectorAll('.csp-pc, .csp-phone')].map((frame) =>
      [...frame.children].map((child) => child.className).join(' ')
    );
  const basic = reserved();
  for (const value of ['simple', 'detail']) {
    await act(async () => button(value).focus());
    assert.deepEqual(reserved(), basic, `${value} reserves the same blocks as standard in both frames`);
    await act(async () => button(value).blur());
  }
  await act(async () => root.unmount());
});
