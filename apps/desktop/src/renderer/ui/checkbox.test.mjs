import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

test('the checkbox is a native one: named by its label, mixed until checked, silent while disabled', async (t) => {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  globalThis.React = React;
  const { Checkbox } = await import('./checkbox.tsx');
  const heard = [];
  const show = (props) =>
    act(async () =>
      root.render(
        React.createElement(
          'label',
          null,
          React.createElement(Checkbox, { onChange: (next, event) => heard.push([next, event.shiftKey]), ...props }),
          'Row'
        )
      )
    );
  const press = (init = {}) =>
    act(async () =>
      document
        .querySelector('input')
        .dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, ...init }))
    );

  await show({ checked: false });
  const box = document.querySelector('label').control;
  assert.equal(box.type, 'checkbox');
  assert.deepEqual([box.checked, box.indeterminate], [false, false]);
  await press({ shiftKey: true });
  assert.deepEqual(heard, [[true, true]]);
  assert.equal(box.checked, false, 'the owner decides what is checked');

  await show({ checked: false, mixed: true });
  assert.deepEqual([box.checked, box.indeterminate], [false, true]);
  await press();
  assert.equal(box.indeterminate, true, 'a press the owner does not follow leaves it mixed');

  await show({ checked: true, mixed: true });
  assert.deepEqual([box.checked, box.indeterminate], [true, false], 'everything checked is not mixed');

  heard.length = 0;
  await show({ checked: true, disabled: true });
  await act(async () => box.click());
  assert.deepEqual(heard, []);
});
