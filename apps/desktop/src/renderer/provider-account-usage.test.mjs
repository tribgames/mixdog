import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { AccountUsage, touchMovesCap } from './provider-account-usage.tsx';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

test('a touch moves the cap once it travels the slop more across than down; one that travels down first scrolls', () => {
  const start = { x: 100, y: 100 };
  assert.equal(touchMovesCap(start, { x: 103, y: 104 }), null, 'too short to tell');
  assert.equal(touchMovesCap(start, { x: 102, y: 60 }), false, 'a vertical swipe');
  assert.equal(touchMovesCap(start, { x: 92, y: 92 }), false, 'a diagonal is no drag');
  assert.equal(touchMovesCap(start, { x: 108, y: 103 }), true, 'a sideways drag');
  assert.equal(touchMovesCap(start, { x: 80, y: 95 }), true, 'leftwards too');
});

// Points stand for a 212px handle from x = 0: with its 12px thumb, the value 50 sits at x = 6 + 0.5 * 200 = 106.
function harness(t) {
  const { dom, root } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['HTMLElement'],
    actEnvironment: false,
    rootId: 'root',
  });
  t.after(async () => {
    await act(async () => root.unmount());
    dom.window.close();
  });
  const caps = [];
  const Harness = () => {
    const [cap, setCap] = React.useState(50);
    return React.createElement(AccountUsage, {
      usage: { windows: [{ label: '5H', usedPct: 20 }], checkedAt: 0, rows: 1 },
      name: 'Work',
      cap,
      onCap: (percent) => {
        caps.push(percent);
        setCap(percent);
      },
    });
  };
  return {
    caps,
    mount: async () => {
      await act(async () => root.render(React.createElement(Harness)));
      const handle = document.querySelector('.provider-account-cap input[type="range"]');
      return handle;
    },
  };
}

const fire = (node, type, props = {}) =>
  act(async () => {
    const event = new window.Event(type, { bubbles: true, cancelable: true });
    for (const [key, value] of Object.entries(props)) Object.defineProperty(event, key, { value });
    node.dispatchEvent(event);
  });
const touchAt = (node, type, x, y) =>
  fire(node, type, { touches: type === 'touchend' ? [] : [{ clientX: x, clientY: y }] });
// What the native range does with each point it is handed: writes it as its value and reports the input.
const nativeValue = (node, value) =>
  act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(node, String(value));
    node.dispatchEvent(new window.Event('input', { bubbles: true }));
  });

test('a vertical swipe pressed on the track never changes the cap', async (t) => {
  const { caps, mount } = harness(t);
  const handle = await mount();
  await touchAt(handle, 'touchstart', 190, 10);
  await nativeValue(handle, 90);
  assert.equal(handle.value, '50', 'the press point is not taken as the value');
  await touchAt(handle, 'touchmove', 191, -30);
  await nativeValue(handle, 90);
  await fire(handle, 'pointercancel', { pointerType: 'touch' });
  await touchAt(handle, 'touchmove', 196, -120);
  await nativeValue(handle, 90);
  await touchAt(handle, 'touchend');
  await fire(handle, 'blur');
  assert.equal(handle.value, '50');
  assert.deepEqual(caps, []);
});

test('a sideways drag, from the track or the thumb, moves the cap and saves it on release', async (t) => {
  const { caps, mount } = harness(t);
  const handle = await mount();
  await touchAt(handle, 'touchstart', 150, 10);
  await touchAt(handle, 'touchmove', 170, 12);
  await nativeValue(handle, 80);
  assert.equal(handle.value, '80');
  assert.deepEqual(caps, [], 'nothing is saved while dragging');
  await fire(handle, 'pointerup', { pointerType: 'touch' });
  await touchAt(handle, 'touchend');
  assert.deepEqual(caps, [80]);

  // The cap is now 80: its thumb sits at 6 + 0.8 * 200 = 166.
  await touchAt(handle, 'touchstart', 166, 10);
  await nativeValue(handle, 80);
  await touchAt(handle, 'touchmove', 146, 11);
  await nativeValue(handle, 70);
  assert.equal(handle.value, '70');
  await fire(handle, 'pointerup', { pointerType: 'touch' });
  assert.deepEqual(caps, [80, 70]);
});

test('a vertical swipe pressed on the thumb never changes the cap', async (t) => {
  const { caps, mount } = harness(t);
  const handle = await mount();
  await touchAt(handle, 'touchstart', 117, 10);
  await nativeValue(handle, 60);
  assert.equal(handle.value, '50', 'a press beside the thumb centre is no drag yet');
  await touchAt(handle, 'touchmove', 118, -20);
  await nativeValue(handle, 60);
  await fire(handle, 'pointercancel', { pointerType: 'touch' });
  await touchAt(handle, 'touchend');
  await fire(handle, 'blur');
  assert.equal(handle.value, '50');
  assert.deepEqual(caps, []);
});

test('a drag the page then takes for its scroll keeps none of its values', async (t) => {
  const { caps, mount } = harness(t);
  const handle = await mount();
  await touchAt(handle, 'touchstart', 106, 10);
  await touchAt(handle, 'touchmove', 126, 12);
  await nativeValue(handle, 60);
  assert.equal(handle.value, '60');
  await fire(handle, 'pointercancel', { pointerType: 'touch' });
  assert.equal(handle.value, '50', 'the cancelled drag gives the value back');
  await touchAt(handle, 'touchmove', 160, -80);
  await nativeValue(handle, 80);
  await touchAt(handle, 'touchend');
  await fire(handle, 'blur');
  assert.equal(handle.value, '50');
  assert.deepEqual(caps, []);
});

test('after a touch, the mouse and the keyboard set the cap as before', async (t) => {
  const { caps, mount } = harness(t);
  const handle = await mount();
  await touchAt(handle, 'touchstart', 190, 10);
  await touchAt(handle, 'touchend');
  await fire(handle, 'pointerdown', { pointerType: 'mouse' });
  await nativeValue(handle, 30);
  assert.equal(handle.value, '30');
  await fire(handle, 'pointerup', { pointerType: 'mouse' });
  assert.deepEqual(caps, [30]);

  await touchAt(handle, 'touchstart', 190, 10);
  await touchAt(handle, 'touchend');
  await fire(handle, 'keydown', { key: 'ArrowRight' });
  await nativeValue(handle, 40);
  assert.equal(handle.value, '40');
  await fire(handle, 'keyup', { key: 'ArrowRight' });
  assert.deepEqual(caps, [30, 40]);
  assert.equal(handle.getAttribute('aria-valuetext'), 'Max 40%');
});
