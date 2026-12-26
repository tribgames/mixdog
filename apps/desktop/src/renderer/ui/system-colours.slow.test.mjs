// The parts in real Chrome where no jsdom test can look: a contrast theme, which drops every fill and shadow, and a
// right-to-left phone.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { appStyles } from '../test-support/app-styles.mjs';
import { freshPage } from '../test-support/shared-chrome.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  expose: ['navigator', 'HTMLElement', 'Element', 'Node', 'MutationObserver', 'getComputedStyle'],
});
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
const { createRoot } = await import('react-dom/client');
const { Button } = await import('./primitives.tsx');
const { Checkbox } = await import('./checkbox.tsx');
const { Chip, ChipButton } = await import('./chip.tsx');
const { Dialog } = await import('./dialog.tsx');
const { Table } = await import('./table.tsx');

const h = React.createElement;

/** A page showing what `element` renders, in the app's styles. */
async function show(t, element, root = '') {
  const drawing = createRoot(document.body.appendChild(document.createElement('div')));
  await act(async () => drawing.render(element));
  const html = document.body.innerHTML;
  await act(async () => drawing.unmount());
  const page = await freshPage(t);
  await page.setContent(
    `<!doctype html><html ${root}><head><style>${await appStyles()}</style></head><body>${html}</body></html>`
  );
  return page;
}

test('in a contrast theme every button, chip and bar can be told from the page', async (t) => {
  const page = await show(
    t,
    h('main', null, [
      h(Button, { key: 'plain' }, 'Save'),
      h(Button, { key: 'main', variant: 'primary' }, 'Send'),
      h(Button, { key: 'off', variant: 'primary', disabled: true }, 'Send'),
      h(Chip, { key: 'chip', tone: 'warn', dot: true }, 'Expired'),
      h(ChipButton, { key: 'filter', pressed: false, onChange() {} }, 'Images'),
      h(ChipButton, { key: 'held', onRemove() {}, removeLabel: 'Remove' }, 'notes.md'),
      h(Checkbox, { key: 'box', checked: true, label: 'Agree', onChange() {} }),
      h(Table, {
        key: 'table',
        label: 'Use',
        columns: [
          { id: 'name', kind: 'name', label: 'Model', value: (row) => row },
          { id: 'share', kind: 'share', label: 'Share', value: () => '40%', parts: () => 40 },
        ],
        rows: ['a'],
        rowKey: (row) => row,
      }),
    ])
  );
  const session = await page.createCDPSession();
  await session.send('Emulation.setEmulatedMedia', { features: [{ name: 'forced-colors', value: 'active' }] });
  const seen = await page.evaluate(() => {
    for (const turning of document.getAnimations()) turning.finish();
    const probe = document.body.appendChild(document.createElement('i'));
    const system = (name) => {
      probe.style.color = name;
      return getComputedStyle(probe).color;
    };
    const look = (node) => {
      const style = getComputedStyle(node);
      return {
        edge: Number.parseFloat(style.borderTopWidth) > 0 ? style.borderTopColor : '',
        fill: style.backgroundColor,
        ink: style.color,
      };
    };
    const all = (selector) => [...document.querySelectorAll(selector)].map(look);
    return {
      contrast: matchMedia('(forced-colors: active)').matches,
      buttons: all('.mx-button'),
      chips: all('.mx-chip, .mx-chip-button'),
      dot: look(document.querySelector('.mx-chip > i')).fill,
      bar: look(document.querySelector('.mx-table-bar')),
      part: look(document.querySelector('.mx-table-bar > b')).fill,
      box: getComputedStyle(document.querySelector('.mx-checkbox')).appearance,
      system: Object.fromEntries(
        ['Canvas', 'CanvasText', 'ButtonText', 'Highlight', 'HighlightText', 'GrayText'].map((name) => [
          name,
          system(name),
        ])
      ),
    };
  });
  const { Canvas, CanvasText, ButtonText, Highlight, HighlightText, GrayText } = seen.system;
  assert.equal(seen.contrast, true);
  assert.deepEqual(
    seen.buttons.map(({ edge }) => edge),
    [ButtonText, Highlight, GrayText]
  );
  assert.deepEqual(
    [seen.buttons[1].fill, seen.buttons[1].ink, seen.buttons[2].ink],
    [Highlight, HighlightText, GrayText]
  );
  assert.deepEqual(
    seen.chips.map(({ edge }) => edge),
    [CanvasText, ButtonText, ButtonText]
  );
  assert.equal(seen.dot, CanvasText);
  assert.deepEqual([seen.bar.edge, seen.part], [CanvasText, Highlight]);
  assert.notEqual(seen.part, Canvas);
  assert.equal(seen.box, 'auto');
});

test('on a right-to-left phone the back arrow keeps its place at the edge the title starts from', async (t) => {
  document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  t.after(() => document.documentElement.removeAttribute('data-mixdog-mobile-tabs'));
  const page = await show(
    t,
    h(Dialog, { size: 'middle', title: 'Name it', onClose() {} }),
    'dir="rtl" data-mixdog-mobile-tabs'
  );
  await page.setViewport({ width: 412, height: 900 });
  const [arrow, width] = await page.evaluate(() => {
    for (const opening of document.getAnimations()) opening.finish();
    const box = document.querySelector('.mx-dialog-close').getBoundingClientRect();
    return [box.right, innerWidth];
  });
  assert.equal(width - arrow, 4);
});
