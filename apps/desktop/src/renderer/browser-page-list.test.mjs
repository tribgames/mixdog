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

/** The picture stands at 300,100 and shows an 800x600 page at half its size. */
async function mount(t, list) {
  const answers = [];
  const host = document.createElement('main');
  host.innerHTML = '<div id="page"><div id="picture"></div><textarea id="line"></textarea></div><section></section>';
  document.body.append(host);
  const at = (id) => ({ current: host.querySelector(id) });
  const [page, picture, keyboard] = ['#page', '#picture', '#line'].map(at);
  picture.current.getBoundingClientRect = () => ({ left: 300, top: 100, width: 400, height: 300 });
  keyboard.current.focus();
  const root = createRoot(host.querySelector('section'));
  const frame = { width: 1600, height: 1200, viewportWidth: 800, viewportHeight: 600 };
  const choose = (id, index) => answers.push([id, index]);
  await act(async () =>
    root.render(React.createElement(BrowserPageList, { list, frame, page, picture, keyboard, choose }))
  );
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const end = async () => {
    await act(async () => root.unmount());
    await new Promise((resolve) => setTimeout(resolve, 0));
    host.remove();
  };
  t.after(() => host.isConnected && end());
  const menu = () => document.querySelector('.mx-menu');
  const options = () => [...menu().querySelectorAll('[role=option]')];
  return { answers, page, keyboard, menu, options, end, anchor: host.querySelector('.browser-page-list') };
}

const press = (target, name) =>
  act(async () => {
    const event = new window.KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true });
    target.dispatchEvent(event);
  });
const focused = () => document.activeElement.textContent;

test("a page's select opens as the app's menu on the element's box, with its groups and disabled options", async (t) => {
  const { anchor, menu, options, answers } = await mount(t, SELECT);
  const { left, top, width, height } = anchor.style;
  assert.deepEqual([left, top, width, height], ['350px', '125px', '100px', '10px']);
  assert.deepEqual(
    options().map((option) => [option.textContent, option.disabled]),
    [
      ['one', false],
      ['no', true],
      ['two', false],
      ['four', false],
      ['four more', false],
    ]
  );
  assert.equal(menu().querySelector('.usage-menu-group').textContent, 'Group');
  assert.equal(menu().querySelectorAll('[role=separator]').length, 1);
  await act(async () => options()[2].click());
  assert.deepEqual(answers, [['list_1', 2]]);
  assert.equal(menu(), null, 'the menu goes with the choice');
});

test('the keys and type-ahead walk the options, Enter chooses, and the focus goes back to the page', async (t) => {
  const { menu, answers, keyboard, end } = await mount(t, SELECT);
  assert.equal(focused(), 'one');
  await press(menu(), 'ArrowDown');
  assert.equal(focused(), 'two', 'a disabled option is passed over');
  await press(menu(), 'f');
  assert.equal(focused(), 'four');
  for (const typed of 'our m') await press(menu(), typed);
  assert.equal(focused(), 'four more');
  await press(menu(), 'Enter');
  assert.deepEqual(answers, [['list_1', 4]]);
  await end();
  assert.equal(document.activeElement, keyboard.current.isConnected ? keyboard.current : document.body);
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
  await act(async () => pressed.page.current.dispatchEvent(new window.PointerEvent('pointerdown', { bubbles: true })));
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
