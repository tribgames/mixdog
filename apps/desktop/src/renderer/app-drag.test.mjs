import assert from 'node:assert/strict';
import test from 'node:test';

import { installTestDom } from './test-support/test-dom.mjs';

const { window } = installTestDom(null, { jsdom: { url: 'https://mixdog.test/' } });
Object.defineProperty(window.navigator, 'userAgent', { configurable: true, get: () => 'Mozilla/5.0 Electron/42' });
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: window.navigator });
const said = [];
let channel;
window.BroadcastChannel = class {
  constructor() {
    channel = this;
  }
  postMessage(message) {
    said.push(message[1]);
  }
};
let page;
window.mixdogDesktop = {
  onBrowserPageDrag: (listener) => {
    page = listener;
    return () => {};
  },
};
const { appDragging, holdAppDrag, onAppDrag } = await import('./app-drag.ts');
const heard = [];
onAppDrag(() => heard.push(appDragging()));
const fire = (type, init = {}) => {
  const event = new window.Event(type, { bubbles: true, cancelable: true });
  Object.assign(event, init);
  window.document.body.dispatchEvent(event);
  return event;
};
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const soon = () => wait(5);

test('a drag that begins here lasts until its end, out of the window and back, and the other windows know', async () => {
  fire('dragstart');
  await soon();
  assert.equal(appDragging(), true);
  fire('dragleave', { relatedTarget: null });
  fire('dragenter');
  assert.equal(appDragging(), true);
  fire('dragend');
  assert.equal(appDragging(), false);
  assert.deepEqual(said.splice(0), [true, false]);
  assert.deepEqual(heard.splice(0), [true, false]);

  // Nothing of a dragstart that is refused.
  window.document.body.addEventListener('dragstart', (event) => event.preventDefault(), { once: true });
  fire('dragstart');
  await soon();
  assert.deepEqual(heard, []);

  // What was dragged left the document, and its end with it.
  fire('dragstart');
  await soon();
  fire('pointermove');
  assert.equal(appDragging(), false);
  assert.deepEqual([said.splice(0), heard.splice(0)], [
    [true, false],
    [true, false],
  ]);
});

test('a drag from elsewhere counts while it is over this window, first over the page or not', () => {
  fire('dragenter');
  fire('dragleave', { relatedTarget: window.document.body });
  assert.equal(appDragging(), true);
  fire('dragleave', { relatedTarget: null });
  assert.equal(appDragging(), false);
  page('over');
  assert.equal(appDragging(), true);
  fire('dragenter');
  fire('drop');
  assert.equal(appDragging(), false);
  assert.deepEqual(said, [], 'its own window tells of it');
  channel.onmessage({ data: [2, true] });
  assert.equal(appDragging(), true, 'one held in another window of the app');
  channel.onmessage({ data: [2, false] });
  assert.equal(appDragging(), false);
});

test('a drag that leaves the page, or is given up there, before the app saw it is over by itself', async () => {
  page('over');
  page('out');
  assert.equal(appDragging(), true, 'it may be on its way into the app');
  await wait(150);
  assert.equal(appDragging(), false);

  // Into the app: the page tells of its leaving late.
  page('over');
  fire('dragenter');
  page('out');
  await wait(150);
  assert.equal(appDragging(), true);
  fire('drop');

  // Or early, and back over the page.
  page('over');
  page('out');
  fire('dragenter');
  await wait(150);
  assert.equal(appDragging(), true);
  fire('dragleave', { relatedTarget: null });
  assert.equal(appDragging(), false);
  page('over');
  page('out');
  page('over');
  await wait(150);
  assert.equal(appDragging(), true);
  fire('pointermove');
  assert.equal(appDragging(), false);
});

test('what a page drags itself is no drag of the app', () => {
  page('own');
  fire('dragenter');
  assert.equal(appDragging(), false);
  page('end');
  fire('dragenter');
  assert.equal(appDragging(), true);
  fire('drop');
});

test('what a pointer holds counts until it is let go, whatever the pointer does', () => {
  const letGo = holdAppDrag();
  fire('pointermove');
  assert.equal(appDragging(), true);
  letGo();
  letGo();
  assert.equal(appDragging(), false);
  assert.deepEqual(said, [true, false]);
});
