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
const { flushSync } = await import('react-dom');
const { Dialog } = await import('./dialog.tsx');
const { hasOpenModal } = await import('../settings/dialog-modality.ts');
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

test('a hint on the title is told by it, and the dialog keeps the plain name', async (t) => {
  await open(t, { hint: 'Of all in use', children: field });
  const title = document.getElementById(card().getAttribute('aria-labelledby'));
  assert.equal(title.textContent, 'Name it');
  assert.equal(title.firstElementChild.dataset.tooltip, 'Of all in use');
  assert.equal(document.activeElement.name, 'name');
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

test('one that closing answers starts on Cancel and takes no stray press', async (t) => {
  const { calls } = await open(t, { mustAnswer: true, main: { label: 'Allow', onClick() {} }, cancel: 'Deny' });
  const layer = card().parentElement;
  assert.equal(card().getAttribute('role'), 'alertdialog');
  assert.equal(document.activeElement, button('Deny'));
  assert.equal(button('Close'), undefined);
  await act(async () => {
    layer.dispatchEvent(new window.MouseEvent('pointerdown', { bubbles: true }));
    layer.dispatchEvent(new window.MouseEvent('click', { bubbles: true }));
  });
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

test('one that takes the place of another gives the focus back to what opened the first', async (t) => {
  const { render, close } = await open(t, { key: 'first', children: field });
  await render({ key: 'second', title: 'Next' });
  assert.equal(document.activeElement.name, 'name');
  await close();
  assert.equal(document.activeElement, opener);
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

test('it starts in the first field one can type in', async (t) => {
  await open(t, {
    children: [
      h('input', { key: 'file', type: 'file' }),
      h('input', { key: 'range', type: 'range' }),
      h('input', { key: 'fixed', readOnly: true }),
      h('div', { key: 'away', style: { display: 'none' } }, h('input')),
      h('div', { key: 'inert', inert: true }, h('input')),
      field,
    ],
  });
  assert.equal(document.activeElement.name, 'name');
});

test('in a pane it holds back that pane alone, and the question over it holds back the dialog', async (t) => {
  const panes = ['one', 'two'].map((name) => {
    const pane = document.body.appendChild(document.createElement('div'));
    pane.className = 'pane-cell';
    pane.append(document.createElement('p'));
    pane.firstChild.append(name);
    t.after(() => pane.remove());
    return pane;
  });
  const { calls } = await open(t, {
    pane: { current: panes[0].firstChild },
    children: field,
    del: { title: 'Delete it?', text: 'Gone.', onDelete() {} },
  });
  assert.ok(panes[0].contains(card()));
  assert.deepEqual([panes[0].firstChild.inert, panes[1].inert, hasOpenModal()], [true, undefined, false]);
  await act(async () => button('Delete').click());
  assert.equal(cards()[0].parentElement.inert, true, 'what stands under the question takes no press');
  document.activeElement.blur();
  await press('Escape', document.body);
  assert.deepEqual([cards().length, calls], [1, []]);
  assert.ok(!cards()[0].parentElement.inert);
  document.activeElement.blur();
  await press('Escape', document.body);
  assert.deepEqual(calls, ['close']);
});

test('Escape belongs to a popover open in it, even one that closes before the dialog hears the key', async (t) => {
  const Popover = () => {
    const [shown, setShown] = React.useState(true);
    React.useEffect(() => {
      const shut = (event) => event.key === 'Escape' && flushSync(() => setShown(false));
      document.addEventListener('keydown', shut, true);
      return () => document.removeEventListener('keydown', shut, true);
    }, []);
    return h('button', { type: 'button', 'aria-haspopup': 'dialog', 'aria-expanded': shown }, 'Period');
  };
  const { calls } = await open(t, { children: h(Popover) });
  await press('Escape', button('Period'));
  assert.deepEqual([button('Period').getAttribute('aria-expanded'), calls], ['false', []]);
  await press('Escape', button('Period'));
  assert.deepEqual(calls, ['close']);
});

test('a poster fills the card and keeps its title for the ear; on a phone it is a sheet, no page', async (t) => {
  const poster = { poster: true, badge: h('button', { type: 'button' }, 'All of it'), children: h('p', null, 'News') };
  await open(t, poster, { phone: true });
  assert.equal(card().parentElement.hasAttribute('data-fill'), false);
  assert.ok(card().parentElement.hasAttribute('data-poster'));
  assert.equal(card().querySelector('.mx-dialog-content'), null);
  assert.equal(document.getElementById(card().getAttribute('aria-labelledby')).textContent, 'Name it');
  assert.equal(document.activeElement, card());
});

test('one that takes another’s place leaves the focus to whoever opened the first', async (t) => {
  opener.focus();
  const root = createRoot(document.body.appendChild(document.createElement('div')));
  t.after(() => act(async () => root.unmount()));
  const show = (props) =>
    act(async () => root.render(props && h(Dialog, { size: 'small', onClose() {}, key: props.title, ...props })));
  await show({ title: 'First' });
  await show({ title: 'Second', follows: true });
  assert.ok(card().parentElement.hasAttribute('data-follows'));
  assert.deepEqual([document.activeElement, opener.closest('main').inert], [card(), true]);
  await show(null);
  assert.equal(opener.closest('main').inert, false);
  assert.notEqual(document.activeElement, opener, 'its opener is a popup that is gone: the caller says where it goes');
});

test('one that leaves gives the page and the focus back at once, answers nothing more, and tells when it is gone', async (t) => {
  let gone;
  const faded = new Promise((resolve) => {
    gone = resolve;
  });
  const { calls, render } = await open(t, { children: field, onGone: () => gone() });
  await render({ leaving: true });
  assert.ok(card().parentElement.hasAttribute('data-leaving'));
  assert.deepEqual([opener.closest('main').inert, document.activeElement, hasOpenModal()], [false, opener, false]);
  await press('Escape', document.body);
  await act(async () => button('Close').click());
  assert.deepEqual(calls, []);
  await faded;
});

test('while its work runs neither the main button nor Enter does anything', async (t) => {
  const done = [];
  await open(t, { children: field, locked: true, main: { label: 'Save', onClick: () => done.push('saved') } });
  await act(async () => button('Save').click());
  assert.deepEqual([done, button('Save').disabled], [[], true]);
});

test('a busy main button locks the dialog by itself, except where closing ends that work', async (t) => {
  const { calls, render } = await open(t, { children: field, main: { label: 'Save', busy: true } });
  await press('Escape');
  assert.deepEqual([calls, button('Close').disabled, button('Cancel').disabled], [[], true, true]);
  await render({ locked: false });
  await act(async () => button('Cancel').click());
  assert.deepEqual(calls, ['close']);
});
