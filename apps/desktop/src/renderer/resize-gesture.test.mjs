import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { isActiveResize, useResizeGesture } from './resize-gesture.ts';

function Handle({ log, shown = true }) {
  const gesture = useResizeGesture((commit) => log.push(commit ? 'commit' : 'revert'));
  if (!shown) return null;
  return React.createElement('div', {
    id: 'handle',
    onPointerDown: (event) => gesture.begin(event),
    ...gesture.handlers,
  });
}

async function run(end) {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['Element', 'HTMLElement', 'Node'],
  });
  const log = [];
  const root = createRoot(document.getElementById('root'));
  const render = (props) => root.render(React.createElement(Handle, { log, ...props }));
  try {
    await act(async () => render());
    const handle = document.getElementById('handle');
    handle.setPointerCapture = () => {};
    handle.releasePointerCapture = () => {};
    await act(async () => handle.dispatchEvent(new dom.window.Event('pointerdown', { bubbles: true })));
    await act(async () => end(handle, dom.window, { log, render }));
    // A second end signal for the same gesture (e.g. lostpointercapture after pointerup) is ignored.
    await act(async () => handle.dispatchEvent(new dom.window.Event('lostpointercapture', { bubbles: true })));
    return [...log];
  } finally {
    await act(async () => root.unmount());
    restore();
  }
}

test('pointerup commits once', async () => {
  assert.deepEqual(await run((h, w) => h.dispatchEvent(new w.Event('pointerup', { bubbles: true }))), ['commit']);
});

test('Escape during the drag reverts like pointercancel; other keys do nothing', async () => {
  const key = (w, init) => new w.KeyboardEvent('keydown', { bubbles: true, ...init });
  assert.deepEqual(await run((_h, w) => w.dispatchEvent(key(w, { key: 'Escape' }))), ['revert']);
  assert.deepEqual(
    await run((h, w) => {
      w.dispatchEvent(key(w, { key: 'a' }));
      h.dispatchEvent(new w.Event('pointerup', { bubbles: true }));
    }),
    ['commit']
  );
  // Once the gesture ended, Escape is no longer ours: it cannot revert a committed drag.
  assert.deepEqual(
    await run((h, w) => {
      h.dispatchEvent(new w.Event('pointerup', { bubbles: true }));
      w.dispatchEvent(key(w, { key: 'Escape' }));
    }),
    ['commit']
  );
});

test('pointercancel, lostpointercapture and window blur revert', async () => {
  assert.deepEqual(await run((h, w) => h.dispatchEvent(new w.Event('pointercancel', { bubbles: true }))), ['revert']);
  assert.deepEqual(await run((h, w) => h.dispatchEvent(new w.Event('lostpointercapture', { bubbles: true }))), [
    'revert',
  ]);
  assert.deepEqual(await run((_h, w) => w.dispatchEvent(new w.Event('blur'))), ['revert']);
});

test('the end of another pointer is not the end of the drag', async () => {
  const ended = await run((h, w, { log }) => {
    for (const type of ['pointerup', 'pointercancel', 'lostpointercapture'])
      h.dispatchEvent(Object.assign(new w.Event(type, { bubbles: true }), { pointerId: 2 }));
    assert.deepEqual(log, []);
    h.dispatchEvent(new w.Event('pointerup', { bubbles: true }));
  });
  assert.deepEqual(ended, ['commit']);
});

test('no element is dragged away while a handle is; after it one is again', async () => {
  const heard = [];
  await run((h, w) => {
    const drag = () => {
      const event = new w.Event('dragstart', { bubbles: true, cancelable: true });
      document.body.dispatchEvent(event);
      return event.defaultPrevented;
    };
    document.addEventListener('dragstart', () => heard.push('drag'));
    assert.deepEqual([drag(), heard.length], [true, 0]);
    h.dispatchEvent(new w.Event('pointerup', { bubbles: true }));
    assert.deepEqual([drag(), heard.length], [false, 1]);
  });
});

test('a handle that leaves the page while it is dragged reverts, though what drew it stays', async () => {
  assert.deepEqual(await run((_h, _w, { render }) => render({ shown: false })), ['revert']);
  assert.equal(isActiveResize(), false);
});
