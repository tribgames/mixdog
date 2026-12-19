import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useRef } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'Node'],
});
test.after(() => dom.window.close());
const { createRoot } = await import('react-dom/client');
const { useComposerFileDrop } = await import('./use-composer-file-drop.ts');

const drag = async (target, type) => {
  const event = new dom.window.Event(type, { bubbles: true, cancelable: true });
  const dataTransfer = { types: ['Files'], items: [], files: [], getData: () => '', dropEffect: '' };
  Object.assign(event, { dataTransfer, relatedTarget: null });
  await act(async () => target.dispatchEvent(event));
  return event;
};

// The composer refused files while it switched conversations, but nothing said so: it took the drag and showed no cue.
test('a transitioning composer refuses held files the documented way and keeps them from the pane', async (t) => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  let shown = null;
  const transitioning = { current: true };
  const idle = async () => {};
  function Composer() {
    const dropTargetRef = useRef(null);
    const { draggingFiles } = useComposerFileDrop({
      dropTargetRef,
      transitioningRef: transitioning,
      projectScope: '',
      attachFiles: idle,
      attachLocalPaths: idle,
      attachProjectPaths: idle,
      insertAbsolutePaths() {},
    });
    shown = draggingFiles;
    return React.createElement('form', { ref: dropTargetRef, id: 'composer' });
  }
  const pane = [];
  host.addEventListener('dragover', (event) => pane.push(event.type));
  await act(async () => root.render(React.createElement(Composer)));
  const composer = document.getElementById('composer');

  const refused = await drag(composer, 'dragover');
  assert.equal(refused.defaultPrevented, false, 'the OS shows its no-drop cursor');
  assert.equal(refused.dataTransfer.dropEffect, 'none');
  assert.equal(composer.hasAttribute('data-drag-invalid'), true);
  assert.equal(shown, false);
  assert.deepEqual(pane, [], 'the pane behind takes no part');

  transitioning.current = false;
  const taken = await drag(composer, 'dragover');
  assert.equal(taken.defaultPrevented, true);
  assert.equal(taken.dataTransfer.dropEffect, 'copy');
  assert.equal(composer.hasAttribute('data-drag-invalid'), false);
  assert.equal(shown, true);

  transitioning.current = true;
  await drag(composer, 'dragover');
  await drag(composer, 'dragleave');
  assert.equal(composer.hasAttribute('data-drag-invalid'), false, 'the refusal leaves with the drag');
});
