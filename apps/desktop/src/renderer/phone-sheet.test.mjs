import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

// The sheet module installs its window listeners as it loads, so the DOM lands first.
const { restore } = installTestDom(null, { html: '<!doctype html><html><body></body></html>' });
after(restore);

const { createRoot } = await import('react-dom/client');
const { usePhoneSheet } = await import('./phone-sheet.tsx');

const h = React.createElement;

/** A picker that opens on its trigger's press and closes on any press outside it, as the app's menus do, and a row
 *  menu stacked over it by the press of its row. */
function StackedSheets() {
  const [picker, setPicker] = React.useState(false);
  const [rowMenu, setRowMenu] = React.useState(false);
  const pickerNode = React.useRef(null);
  usePhoneSheet(picker, () => setPicker(false));
  usePhoneSheet(rowMenu, () => setRowMenu(false));
  React.useEffect(() => {
    if (!picker) return undefined;
    const outside = (event) => {
      if (!pickerNode.current?.contains(event.target)) setPicker(false);
    };
    document.addEventListener('pointerdown', outside, true);
    return () => document.removeEventListener('pointerdown', outside, true);
  }, [picker]);
  return h(
    React.Fragment,
    null,
    h('button', { type: 'button', id: 'trigger', onPointerDown: () => setPicker(true) }, 'Open'),
    picker &&
      h(
        'div',
        { id: 'picker', ref: pickerNode, 'data-phone-sheet': '' },
        h('button', { type: 'button', id: 'row', onPointerDown: () => setRowMenu(true) }, 'Row')
      ),
    rowMenu && h('div', { id: 'row-menu', 'data-phone-sheet': '' }, 'Row menu')
  );
}

test('a sheet outlives the click ending its opening press, and a scrim tap closes only the newest sheet', async (t) => {
  const html = document.documentElement;
  html.setAttribute('data-mixdog-mobile-tabs', '');
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    html.removeAttribute('data-mixdog-mobile-tabs');
  });
  await act(async () => root.render(h(StackedSheets)));

  const fire = (element, type) =>
    act(async () => element.dispatchEvent(new window.MouseEvent(type, { bubbles: true, cancelable: true })));
  const tap = async (element) => {
    await fire(element, 'pointerdown');
    await fire(element, 'click');
  };
  const scrim = () => document.querySelector('.mx-sheet-scrim');
  const openSheets = () => ['picker', 'row-menu'].filter((id) => document.getElementById(id));

  await fire(document.getElementById('trigger'), 'pointerdown');
  // The click ending that press lands on the scrim that has just appeared under the finger.
  await fire(scrim(), 'click');
  assert.deepEqual(openSheets(), ['picker']);

  await fire(document.getElementById('row'), 'pointerdown');
  assert.deepEqual(openSheets(), ['picker', 'row-menu']);

  await tap(scrim());
  assert.deepEqual(openSheets(), ['picker'], 'the row menu closes and the picker under it stays');

  await tap(scrim());
  assert.deepEqual(openSheets(), []);
  assert.equal(scrim().hidden, true, 'the scrim leaves with the last sheet');
});
