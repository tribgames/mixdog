import assert from 'node:assert/strict';
import test, { afterEach } from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'KeyboardEvent', 'CustomEvent', 'navigator'],
});
// React's IE input polyfill runs on focus in this jsdom setup and needs these.
window.HTMLElement.prototype.attachEvent = function attachEvent(_name, handler) {
  this.propertyChange = handler;
};
window.HTMLElement.prototype.detachEvent = () => {};

const { ScreenKeyboardBar } = await import('./RemoteScreenPane.tsx');
const { useScreenInput } = await import('./use-screen-input.ts');
const { createScreenGestureAdapter } = await import('./remote-screen-gesture.ts');
const { createScreenCursorStore } = await import('./remote-screen-touch.ts');
const { nextScreenViewport, screenViewportLayout } = await import('./remote-screen-viewport.ts');
const { SEND_BAR_SENTINEL } = await import('./remote-send-bar.ts');

const SIZE = { width: 1920, height: 1080 };

function Harness({ rig, enabled }) {
  const stageRef = React.useRef(null);
  const fieldRef = React.useRef(null);
  const input = useScreenInput({
    stageRef,
    fieldRef,
    live: true,
    mode: 'direct',
    viewport: rig.viewport,
    cursor: rig.cursor,
    adapter: rig.adapter,
    sendAll: rig.sendAll,
    ring: rig.ring,
    releaseRef: rig.releaseRef,
  });
  return React.createElement(
    'div',
    null,
    React.createElement('div', { ref: stageRef, className: 'remote-screen-stage' }),
    React.createElement(ScreenKeyboardBar, {
      fieldRef,
      handlers: input.handlers,
      onSend: input.onSend,
      visible: true,
      enabled,
    })
  );
}

let mounted = null;
afterEach(async () => {
  if (mounted) await act(async () => mounted.unmount());
  mounted?.host.remove();
  mounted = null;
});

async function mount({ enabled = true } = {}) {
  let state = nextScreenViewport(null, { width: 390, height: 700 }, false, SIZE);
  const sent = [];
  const rig = {
    viewport: {
      layout: () => screenViewportLayout(state),
      view: () => state.view,
      setView: (view) => {
        state = { ...state, view };
      },
      origin: () => ({ x: 0, y: 0 }),
    },
    cursor: createScreenCursorStore(() => null),
    adapter: createScreenGestureAdapter({ size: () => SIZE }),
    sendAll: (inputs) => sent.push(...inputs),
    ring: () => {},
    releaseRef: { current: () => {} },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Harness, { rig, enabled })));
  mounted = { unmount: () => root.unmount(), host };
  const stage = host.querySelector('.remote-screen-stage');
  const textarea = host.querySelector('textarea');
  const send = host.querySelector('button.send-button');
  const events = [];
  textarea.addEventListener('focus', () => events.push('focus'));
  textarea.addEventListener('blur', () => events.push('blur'));
  const props = textarea[Object.keys(textarea).find((name) => name.startsWith('__reactProps$'))];
  const touch = (target, type, touches, changed) => {
    const event = new window.TouchEvent(type, { bubbles: true, cancelable: true });
    const list = (points) => points.map(([identifier, clientX, clientY]) => ({ identifier, clientX, clientY, target }));
    Object.defineProperty(event, 'touches', { value: list(touches) });
    Object.defineProperty(event, 'changedTouches', { value: list(changed) });
    target.dispatchEvent(event);
    return event;
  };
  return { stage, textarea, send, sent, events, props, touch, rig };
}

test('typing stays in the bar; send delivers the whole text once, clears it and keeps focus', async () => {
  const t = await mount();
  await act(async () => t.textarea.focus());
  const type = async (value) => {
    t.textarea.value = value;
    await act(async () => t.textarea.dispatchEvent(new window.Event('input', { bubbles: true })));
  };
  await type(`${SEND_BAR_SENTINEL}hello 한`);
  assert.deepEqual(t.sent, []);
  await act(async () => t.send.click());
  assert.deepEqual(t.sent, [{ type: 'screen-text', text: 'hello 한' }]);
  assert.equal(t.textarea.value, SEND_BAR_SENTINEL);
  assert.equal(document.activeElement, t.textarea);
  // Enter in the bar sends the same way; an empty bar's send is one Enter key.
  t.sent.length = 0;
  await type(`${SEND_BAR_SENTINEL}ls`);
  await act(async () => {
    t.textarea.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  });
  assert.deepEqual(t.sent, [{ type: 'screen-text', text: 'ls' }]);
  t.sent.length = 0;
  await act(async () => t.send.click());
  assert.deepEqual(
    t.sent.map((input) => [input.action, input.vk]),
    [
      ['down', 0x0d],
      ['up', 0x0d],
    ]
  );
});

test('disabled (the PC accepts no control): the bar takes no typing and sends nothing', async () => {
  const t = await mount({ enabled: false });
  assert.equal(t.textarea.disabled, true);
  assert.equal(t.send.disabled, true);
  await act(async () => t.send.click());
  assert.deepEqual(t.sent, []);
});
