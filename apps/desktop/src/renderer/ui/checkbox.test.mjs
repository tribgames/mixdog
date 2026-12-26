import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  expose: ['navigator', 'HTMLElement', 'Element', 'Node', 'getComputedStyle'],
});
const { createRoot } = await import('react-dom/client');
const { Checkbox } = await import('./checkbox.tsx');
const { Choice } = await import('./choice.tsx');
const { Row } = await import('./group.tsx');

const h = React.createElement;

async function show(t, draw) {
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const heard = [];
  const said = [];
  t.mock.method(console, 'error', (line) => said.push(String(line)));
  const render = (props) =>
    act(async () =>
      root.render(draw(h(Checkbox, { onChange: (next, event) => heard.push([next, event.shiftKey]), ...props })))
    );
  const press = (init = {}) =>
    act(async () =>
      host
        .querySelector('input')
        .dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, ...init }))
    );
  return { host, heard, said, render, press };
}

test('the checkbox is a native one: named by its label, mixed until checked, silent while disabled', async (t) => {
  const { host, heard, said, render, press } = await show(t, (box) => h('label', null, box, 'Row'));
  await render({ checked: false });
  const box = host.querySelector('label').control;
  assert.equal(box.type, 'checkbox');
  assert.deepEqual([box.checked, box.indeterminate], [false, false]);
  await press({ shiftKey: true });
  assert.deepEqual(heard, [[true, true]]);
  assert.equal(box.checked, false, 'the owner decides what is checked');

  await render({ checked: false, mixed: true });
  assert.deepEqual([box.checked, box.indeterminate], [false, true]);
  await press();
  assert.equal(box.indeterminate, true, 'a press the owner does not follow leaves it mixed');

  await render({ checked: true, mixed: true });
  assert.deepEqual([box.checked, box.indeterminate], [true, false], 'everything checked is not mixed');

  heard.length = 0;
  await render({ checked: true, disabled: true });
  await act(async () => box.click());
  await render({ checked: false, 'aria-disabled': true });
  await press();
  assert.deepEqual([heard, said], [[], []]);
});

test('a row names it and marks it refused; a choice in a row keeps its own words', async (t) => {
  const { host, render, said } = await show(t, (box) => h(Row, { title: 'Agree', error: 'Needed to go on.' }, box));
  const ref = React.createRef();
  await render({ checked: false, ref });
  const box = host.querySelector('input');
  assert.equal(ref.current, box);
  assert.equal(host.querySelector('label').control, box);
  assert.deepEqual([box.getAttribute('aria-label'), box.getAttribute('aria-invalid')], ['Agree', 'true']);
  assert.equal(document.getElementById(box.getAttribute('aria-describedby')).textContent, 'Needed to go on.');

  const choice = await show(t, (control) => h(Row, { title: 'Days' }, h(Choice, { control }, 'Monday')));
  await choice.render({ checked: false });
  const day = choice.host.querySelector('input');
  assert.deepEqual([day.getAttribute('aria-label'), day.labels[0].textContent], [null, 'Monday']);
  assert.deepEqual(said, []);
});

test('one that nothing names is reported', async (t) => {
  const { render, said } = await show(t, (box) => box);
  await render({ checked: false });
  assert.ok(said.some((line) => /has no name/.test(line)));
});
