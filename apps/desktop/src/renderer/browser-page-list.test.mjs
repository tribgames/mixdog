// The open list of a page's own select or suggesting field, drawn over the element's place in the page's picture.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement', 'HTMLInputElement', 'Event', 'KeyboardEvent', 'MouseEvent', 'PointerEvent'],
});
dom.window.HTMLElement.prototype.scrollIntoView = () => {};
const { createRoot } = await import('react-dom/client');
const { BrowserPageList } = await import('./BrowserPageList.tsx');
test.after(() => dom.window.close());

const SELECT = {
  id: 'list_1',
  kind: 'select',
  box: { x: 100, y: 50, width: 200, height: 20 },
  viewport: { width: 800, height: 600 },
  options: [
    { label: 'one' },
    { label: 'no', disabled: true },
    { label: 'two', group: 'Group' },
    { label: 'four', separator: true },
    { label: 'four more' },
  ],
  selected: 0,
};

/** The picture stands at 300,100 and shows an 800x600 page at half its size, in a pane at 250,80. `paneWidth`: the
 *  pane's own width where it is drawn scaled. */
async function mount(t, list, { phone = false, paneWidth, menuSize } = {}) {
  const answers = [];
  const host = document.createElement('main');
  host.innerHTML = '<div id="page"><div id="picture"></div><textarea id="line"></textarea></div><section></section>';
  document.body.append(host);
  const at = (id) => ({ current: host.querySelector(id) });
  const [page, picture, keyboard] = ['#page', '#picture', '#line'].map(at);
  picture.current.getBoundingClientRect = () => ({ left: 300, top: 100, width: 400, height: 300 });
  keyboard.current.focus();
  const pane = host.querySelector('section');
  pane.getBoundingClientRect = () => ({ left: 250, top: 80, right: 750, bottom: 480, width: 500, height: 400 });
  if (paneWidth) Object.defineProperty(pane, 'offsetWidth', { value: paneWidth });
  if (menuSize) {
    const { prototype } = window.HTMLElement;
    const size = { offsetWidth: menuSize[0], scrollHeight: menuSize[1] };
    for (const [name, value] of Object.entries(size)) {
      const own = Object.getOwnPropertyDescriptor(prototype, name);
      Object.defineProperty(prototype, name, {
        configurable: true,
        get() {
          return this.className === 'browser-page-options' ? value : 0;
        },
      });
      t.after(() => (own ? Object.defineProperty(prototype, name, own) : delete prototype[name]));
    }
  }
  const root = createRoot(pane);
  const choose = (id, index) => answers.push([id, index]);
  await act(async () =>
    root.render(React.createElement(BrowserPageList, { list, page, picture, keyboard, phone, choose }))
  );
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const end = async () => {
    await act(async () => root.unmount());
    await new Promise((resolve) => setTimeout(resolve, 0));
    host.remove();
  };
  t.after(() => host.isConnected && end());
  const layer = host.querySelector('.browser-page-list');
  const menu = () => layer.querySelector('[role=listbox]');
  const options = () => [...menu().querySelectorAll('[role=option]')];
  return { answers, page, keyboard, menu, options, end, layer };
}

const press = (target, name) =>
  act(async () => {
    const event = new window.KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true });
    target.dispatchEvent(event);
  });
const active = (menu) => menu.querySelector('[data-active="true"]')?.textContent;

test('the keys and type-ahead walk the options, Enter chooses, and the focus goes back to the page', async (t) => {
  const { menu, answers, keyboard, end } = await mount(t, SELECT);
  assert.equal(document.activeElement, menu());
  assert.equal(active(menu()), 'one');
  await press(menu(), 'ArrowDown');
  assert.equal(active(menu()), 'two', 'a disabled option is passed over');
  await press(menu(), 'f');
  assert.equal(active(menu()), 'four');
  for (const typed of 'our m') await press(menu(), typed);
  assert.equal(active(menu()), 'four more');
  await press(menu(), 'ArrowDown');
  assert.equal(active(menu()), 'four more', 'the last one is the end');
  await press(menu(), 'Enter');
  assert.deepEqual(answers, [['list_1', 4]]);
  await end();
  assert.equal(document.activeElement, keyboard.current.isConnected ? keyboard.current : document.body);
});
