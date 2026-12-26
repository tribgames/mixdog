// The frame of every popup: what opens, closes and guards it, and what a phone makes of it.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main><button id="opener">Open</button></main></body></html>',
  expose: ['navigator', 'HTMLElement', 'Element', 'Node', 'MutationObserver', 'getComputedStyle', 'FormData'],
});
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLElement.prototype.scrollIntoView ??= () => {};
const { createRoot } = await import('react-dom/client');
const { Dialog } = await import('./dialog.tsx');
const { TextField } = await import('./fields.tsx');
const { Row } = await import('./group.tsx');
const { Select } = await import('./select.tsx');

const h = React.createElement;
const opener = document.getElementById('opener');
const cards = () => [...document.querySelectorAll('.mx-dialog-card')];
const card = () => cards().at(-1);
const button = (label, from = card()) =>
  [...from.querySelectorAll('button')].find(
    (node) => node.textContent === label || node.getAttribute('aria-label') === label
  );
const press = (key, target = document.activeElement) =>
  act(async () => target.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })));

async function open(t, props, { phone = false } = {}) {
  document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', phone);
  opener.focus();
  const root = createRoot(document.body.appendChild(document.createElement('div')));
  const calls = [];
  const render = (next) =>
    act(async () =>
      root.render(h(Dialog, { size: 'small', title: 'Name it', onClose: () => calls.push('close'), ...props, ...next }))
    );
  await render();
  let shut = false;
  const close = async () => {
    if (shut) return;
    shut = true;
    await act(async () => root.unmount());
  };
  t.after(async () => {
    await close();
    document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
  });
  return { calls, render, close };
}

const field = h(Row, { key: 'name', title: 'Name' }, h(TextField, { name: 'name', defaultValue: 'mine' }));

test('it is named by its title, starts in its first field, holds the page back and gives the focus back', async (t) => {
  const { close } = await open(t, { children: field });
  assert.equal(card().getAttribute('role'), 'dialog');
  assert.equal(document.getElementById(card().getAttribute('aria-labelledby')).textContent, 'Name it');
  assert.equal(document.activeElement.name, 'name');
  assert.equal(opener.closest('main').inert, true);
  await close();
  assert.equal(opener.closest('main').inert, false);
  assert.equal(document.activeElement, opener);
});

test('Escape, a press beside the card and Cancel close it, unless it is locked', async (t) => {
  const main = { label: 'Save' };
  const { calls, render } = await open(t, { children: field, main });
  const beside = () => {
    const layer = card().parentElement;
    return act(async () => {
      layer.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true }));
      layer.dispatchEvent(new window.MouseEvent('click', { bubbles: true }));
    });
  };
  await press('Escape');
  document.activeElement.blur();
  await press('Escape', document.body);
  await beside();
  await act(async () => button('Cancel').click());
  await act(async () => button('Close').click());
  assert.equal(calls.length, 5);
  await render({ locked: true });
  await press('Escape', card().querySelector('input'));
  await beside();
  assert.equal(calls.length, 5);
  assert.ok(button('Cancel').disabled && button('Close').disabled);
});

test('Escape closes an open list first and leaves the dialog', async (t) => {
  const { calls } = await open(t, {
    children: h(
      Row,
      { title: 'Kind' },
      h(Select, {
        value: 'a',
        options: [
          { value: 'a', label: 'A' },
          { value: 'b', label: 'B' },
        ],
      })
    ),
  });
  const trigger = card().querySelector('[role="combobox"]');
  trigger.focus();
  await press('ArrowDown');
  assert.equal(trigger.getAttribute('aria-expanded'), 'true');
  await press('Escape');
  assert.equal(trigger.getAttribute('aria-expanded'), 'false');
  assert.deepEqual(calls, []);
});

test('the main button submits the form; a disabled or busy one takes no Enter either', async (t) => {
  const sent = [];
  const props = {
    children: field,
    main: { label: 'Save' },
    onSubmit: (form) => sent.push(new FormData(form).get('name')),
  };
  const { render } = await open(t, props);
  await act(async () => button('Save').click());
  assert.deepEqual(sent, ['mine']);
  await render({ main: { label: 'Save', disabled: true } });
  await act(async () => card().dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  assert.deepEqual(sent, ['mine']);
});

test('Delete asks first, on Cancel, and Escape there answers the question alone', async (t) => {
  const deleted = [];
  const { calls } = await open(t, {
    children: field,
    main: { label: 'Save' },
    del: { title: 'Delete it?', text: 'It is gone for good.', onDelete: () => deleted.push('it') },
  });
  assert.equal(card().querySelector('.mx-dialog-foot').firstElementChild.textContent, 'Delete');
  const ask = async () => {
    button('Delete', cards()[0]).focus();
    await act(async () => document.activeElement.click());
  };
  await ask();
  assert.equal(cards().length, 2);
  assert.equal(card().getAttribute('role'), 'alertdialog');
  assert.equal(document.getElementById(card().getAttribute('aria-describedby')).textContent, 'It is gone for good.');
  assert.equal(document.activeElement.textContent, 'Cancel');
  await press('Escape');
  assert.equal(cards().length, 1);
  assert.equal(document.activeElement.textContent, 'Delete');
  await ask();
  await act(async () => button('Delete').click());
  assert.deepEqual([deleted, calls, cards().length], [['it'], [], 1]);
});

test('a phone makes a page of it behind a back arrow and raises no keyboard; a question keeps its card', async (t) => {
  const page = await open(t, { children: field }, { phone: true });
  assert.ok(card().parentElement.hasAttribute('data-fill'));
  assert.equal(card().querySelector('header').firstElementChild.getAttribute('aria-label'), 'Close');
  assert.equal(document.activeElement, card());
  await page.close();
  await open(t, { size: 'question', main: { label: 'Leave' } }, { phone: true });
  assert.equal(card().parentElement.hasAttribute('data-fill'), false);
  assert.equal(card().querySelector('header').lastElementChild.getAttribute('aria-label'), 'Close');
  assert.equal(document.activeElement.textContent, 'Leave');
});
