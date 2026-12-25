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
const SUGGESTIONS = {
  ...SELECT,
  kind: 'suggestions',
  options: [{ label: 'apple' }, { label: 'pear', detail: 'Birne' }],
  selected: -1,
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
const edges = ({ left, top, width, height }) => [left, top, width, height];

test("a page's list is drawn inside the page's picture, under its element, with groups and disabled options", async (t) => {
  const { layer, menu, options, answers } = await mount(t, SELECT, { menuSize: [120, 80] });
  assert.deepEqual(edges(layer.style), ['50px', '20px', '400px', '300px'], 'the layer is the picture');
  assert.deepEqual([menu().style.left, menu().style.top, menu().style.minWidth], ['50px', '35px', '100px']);
  assert.equal(document.querySelector('.mx-menu'), null, 'it is not a menu of the app');
  assert.deepEqual(
    options().map((option) => [option.textContent, option.getAttribute('aria-disabled')]),
    [
      ['one', null],
      ['no', 'true'],
      ['two', null],
      ['four', null],
      ['four more', null],
    ]
  );
  assert.equal(menu().querySelector('.browser-page-option-group').textContent, 'Group');
  assert.equal(menu().querySelectorAll('hr').length, 1);
  await act(async () => options()[1].click());
  assert.deepEqual(answers, [], 'a disabled option is none');
  await act(async () => options()[2].click());
  assert.deepEqual(answers, [['list_1', 2]]);
  assert.equal(menu(), null, 'the list goes with the choice');
});

test('a list is held to the picture: it turns at the lower edge and never passes a side', async (t) => {
  const low = { ...SELECT, box: { x: 700, y: 560, width: 90, height: 20 } };
  const { menu } = await mount(t, low, { menuSize: [200, 150] });
  assert.deepEqual([menu().style.left, menu().style.top], ['200px', '130px']);
});

test('a list written from right to left stands on the right edge of its element', async (t) => {
  const { menu } = await mount(t, { ...SELECT, rtl: true }, { menuSize: [130, 80] });
  assert.equal(menu().dir, 'rtl');
  assert.equal(menu().style.left, '20px');
});

test('a pane drawn at half its size scales the list once', async (t) => {
  const { layer, menu } = await mount(t, SELECT, { paneWidth: 1000, menuSize: [120, 80] });
  assert.deepEqual(edges(layer.style), ['100px', '40px', '800px', '600px']);
  assert.deepEqual([menu().style.left, menu().style.top, menu().style.minWidth], ['100px', '70px', '200px']);
});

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

test('a disabled option that is selected is neither active nor answered', async (t) => {
  for (const key of ['Enter', ' ']) {
    const { menu, answers, end } = await mount(t, { ...SELECT, selected: 1 });
    assert.equal(active(menu()), undefined);
    await press(menu(), key);
    assert.deepEqual(answers, [['list_1', null]], 'both sides close without a choice');
    await end();
  }
  const { menu, answers } = await mount(t, { ...SELECT, selected: 1 });
  await press(menu(), 'ArrowDown');
  await press(menu(), 'Enter');
  assert.deepEqual(answers, [['list_1', 0]]);
});

for (const phone of [false, true])
  test(`a press on the bars beside the picture tells the page to close its list (${phone ? 'phone' : 'window'})`, async (t) => {
    const { menu, answers, page } = await mount(t, SELECT, { phone });
    const bar = new window.PointerEvent('pointerdown', { bubbles: true, clientX: 500, clientY: 90 });
    await act(async () => page.current.dispatchEvent(bar));
    assert.equal(menu(), null);
    assert.deepEqual(answers, [['list_1', null]]);
  });

for (const list of [SELECT, SUGGESTIONS])
  test(`a press outside the page closes a list of ${list.kind}`, async (t) => {
    const { menu, answers } = await mount(t, list);
    await act(async () => document.body.dispatchEvent(new window.PointerEvent('pointerdown', { bubbles: true })));
    assert.equal(menu(), null);
    assert.deepEqual(answers, [['list_1', null]]);
  });

for (const list of [SELECT, SUGGESTIONS])
  test(`on a phone a list of ${list.kind} is a sheet in the picture, closed by a tap beside it`, async (t) => {
    const { layer, menu, options, answers } = await mount(t, list, { phone: true });
    assert.equal(menu().style.bottom, '0px');
    assert.ok('phone' in layer.dataset);
    await act(async () => layer.querySelector('.browser-page-list-beside').click());
    assert.deepEqual(answers, [['list_1', null]]);
    assert.equal(options.length, 0);
  });

test('Escape and the window losing focus close without a choice; a press on the page is left to the page', async (t) => {
  const escaped = await mount(t, SELECT);
  await press(escaped.menu(), 'Escape');
  assert.deepEqual(escaped.answers, [['list_1', null]]);
  await escaped.end();

  const left = await mount(t, SELECT);
  await act(async () => window.dispatchEvent(new window.Event('blur')));
  assert.deepEqual(left.answers, [['list_1', null]]);
  await left.end();

  const pressed = await mount(t, SELECT);
  const onPicture = new window.PointerEvent('pointerdown', { bubbles: true, clientX: 500, clientY: 250 });
  await act(async () => pressed.page.current.dispatchEvent(onPicture));
  assert.equal(pressed.menu(), null);
  assert.deepEqual(pressed.answers, [], 'the press itself closes the engine’s list');
});

test('suggestions leave the focus and the typing to the field', async (t) => {
  const { menu, options, answers, keyboard } = await mount(t, SUGGESTIONS);
  assert.equal(document.activeElement, keyboard.current);
  assert.deepEqual(
    options().map((option) => option.textContent),
    ['apple', 'pearBirne']
  );
  const seen = [];
  keyboard.current.addEventListener('keydown', (event) => seen.push(event.key));
  await press(keyboard.current, 'Enter');
  await press(keyboard.current, 'a');
  await press(keyboard.current, 'ArrowUp');
  await press(keyboard.current, 'Enter');
  assert.deepEqual(answers, [['list_1', 1]]);
  assert.deepEqual(seen, ['Enter', 'a'], 'only what the list has no use for reaches the page');
  assert.equal(menu(), null);
});
