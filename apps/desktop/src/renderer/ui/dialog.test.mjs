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
const pressBeside = () => {
  const layer = card().parentElement;
  return act(async () => {
    layer.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true }));
    layer.dispatchEvent(new window.MouseEvent('click', { bubbles: true }));
  });
};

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

test('one that closing answers starts on Cancel and takes no stray press', async (t) => {
  const { calls } = await open(t, { mustAnswer: true, main: { label: 'Allow', onClick() {} }, cancel: 'Deny' });
  assert.equal(card().getAttribute('role'), 'alertdialog');
  assert.equal(document.activeElement, button('Deny'));
  assert.equal(button('Close'), undefined);
  await pressBeside();
  assert.deepEqual(calls, []);
  await press('Escape');
  assert.deepEqual(calls, ['close']);
});

test('a question whose answer deletes or interrupts starts on Cancel, any other on its answer', async (t) => {
  const asked = async (main) => {
    const { close } = await open(t, { size: 'question', main: { label: 'Go on', onClick() {}, ...main } });
    const first = document.activeElement.textContent;
    await close();
    return first;
  };
  assert.equal(await asked({}), 'Go on');
  assert.equal(await asked({ danger: true }), 'Cancel');
  assert.equal(await asked({ interrupts: true }), 'Cancel');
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

test('nothing done in it reaches what opened it, while the document still hears it', async (t) => {
  const heard = [];
  const hear = Object.fromEntries(
    ['onClick', 'onPointerDown', 'onKeyDown', 'onSubmit', 'onChange', 'onFocus', 'onContextMenu', 'onDrop'].map(
      (name) => [name, () => heard.push(name)]
    )
  );
  const sent = [];
  const root = createRoot(document.body.appendChild(document.createElement('div')));
  t.after(() => act(async () => root.unmount()));
  await act(async () =>
    root.render(
      h(
        'form',
        hear,
        h(Dialog, {
          size: 'small',
          title: 'Name it',
          onClose: () => sent.push('closed'),
          onSubmit: () => sent.push('saved'),
          main: { label: 'Save' },
          del: { title: 'Delete it?', text: 'Gone.', onDelete: () => sent.push('deleted') },
          children: field,
        })
      )
    )
  );
  const outside = [];
  const listen = (event) => outside.push(event.type);
  for (const type of ['pointerdown', 'keydown', 'click']) document.addEventListener(type, listen);
  t.after(() => {
    for (const type of ['pointerdown', 'keydown', 'click']) document.removeEventListener(type, listen);
  });
  const input = card().querySelector('input');
  await press('a', input);
  await act(async () => {
    for (const type of ['pointerdown', 'contextmenu', 'click', 'drop', 'input'])
      input.dispatchEvent(new window.Event(type, { bubbles: true, cancelable: true }));
  });
  assert.deepEqual(outside, ['keydown', 'pointerdown', 'click']);
  await act(async () => button('Save').click());
  await act(async () => button('Delete').click());
  await act(async () => button('Delete').click());
  await press('Escape', card());
  assert.deepEqual([sent, heard], [['saved', 'deleted', 'closed'], []]);
});
