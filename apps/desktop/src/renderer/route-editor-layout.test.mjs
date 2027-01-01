import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Node', 'HTMLElement', 'Event', 'KeyboardEvent', 'navigator'],
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
window.HTMLElement.prototype.scrollIntoView = () => {};
after(restore);

const { createRoot } = await import('react-dom/client');
const { ModelRouteEditor } = await import('./ModelRouteEditor.tsx');

const models = [{ provider: 'openai-oauth', model: 'gpt-5.5', effortOptions: [{ value: 'high', label: 'High' }] }];
const rect = (left, top, width, height) => () => new window.DOMRect(left, top, width, height);

const picked = { provider: 'openai-oauth', model: 'gpt-5.5', effort: 'high' };
const unpicked = { provider: '', model: '' };
const key = (name) => new window.KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true });

/** Opens the menu of a field filling a side panel of `width`, then its `row`: the sheet, and the pane it opened. */
async function openPane(width, row, { value = picked, top = 100, open = (field) => field.click() } = {}) {
  const panel = document.createElement('main');
  panel.className = 'workbench-side-panel';
  panel.getBoundingClientRect = rect(0, 0, width, 700);
  document.body.append(panel);
  const root = createRoot(panel);
  const props = { ariaLabel: 'Model', models, value, onChange() {} };
  await act(async () => root.render(React.createElement(ModelRouteEditor, props)));
  const field = panel.querySelector('.mx-pick-room button');
  field.getBoundingClientRect = rect(16, top, width - 32, 32);
  await act(async () => open(field));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const sheet = document.querySelector('.route-sheet');
  const sheetWidth = sheet.style.width;
  const sheetSide = sheet.dataset.placement;
  await act(async () => document.querySelectorAll('.route-sheet-row')[row].click());
  const drilled = sheet.hasAttribute('data-drilled');
  const pane = drilled ? sheet : document.querySelector('.route-sheet-flyout:not([hidden])');
  const opened = { sheet: sheetWidth, drilled, pane: [pane.style.left, pane.style.width] };
  const sides = [sheetSide, pane.dataset.placement, pane.style.top, pane.style.height];
  await act(async () => root.unmount());
  panel.remove();
  return { opened, sides };
}

test("a field's menu keeps the composer panel's width, however wide the field is", async () => {
  const { opened } = await openPane(900, 1);
  assert.deepEqual(opened, { sheet: '224px', drilled: false, pane: ['246px', '224px'] });
});

test('a side panel with no room beside the sheet opens its panes in the sheet, not over the conversation', async () => {
  const effort = await openPane(400, 1);
  assert.deepEqual(effort.opened, { sheet: '224px', drilled: true, pane: ['16px', '224px'] });
  // The model catalog widens to its own width.
  const catalog = await openPane(400, 0);
  assert.deepEqual(catalog.opened, { sheet: '224px', drilled: true, pane: ['16px', '280px'] });
});

test('a pane too tall for the strip its short sheet opened in goes to the other side of the field', async () => {
  // A new fallback row: no model yet, one sheet row, 68px left under the field in a 700px panel.
  const open = (field) => field.dispatchEvent(key('ArrowDown'));
  const { opened, sides } = await openPane(400, 0, { value: unpicked, top: 600, open });
  assert.equal(opened.drilled, true);
  assert.deepEqual(sides, ['below', 'above', '200px', '394px']);
});

test('a field with no model opens the model list in one press, and its sheet once a model is picked', async (t) => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const chosen = [];
  const render = (value) =>
    act(async () =>
      root.render(
        React.createElement(ModelRouteEditor, {
          ariaLabel: 'Model',
          models,
          value,
          onChange: (selection) => chosen.push(selection.model),
        })
      )
    );
  const press = () => act(async () => host.querySelector('button').click());
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const list = () =>
    document.querySelector('.route-sheet[data-drilled], .route-sheet-flyout--model:not([hidden])')?.textContent;
  const sheet = () => document.querySelector('.route-sheet[data-state="open"]');

  await render(unpicked);
  await press();
  assert.match(list(), /gpt-5\.5/i);
  // Escape steps out of the list to its row, then closes the sheet onto the field.
  await act(async () => window.dispatchEvent(key('Escape')));
  await settle();
  assert.equal(list(), undefined);
  assert.ok(document.activeElement.matches('.route-sheet-row'));
  await act(async () => window.dispatchEvent(key('Escape')));
  await settle();
  assert.equal(sheet(), null);
  assert.equal(document.activeElement, host.querySelector('button'));

  // A press outside closes the list and the sheet at once, and a second press of the field does too.
  await press();
  await act(async () => document.body.dispatchEvent(new window.Event('pointerdown', { bubbles: true })));
  assert.equal(sheet(), null);
  await press();
  await press();
  assert.equal(sheet(), null);

  await press();
  await act(async () => document.querySelector('.model-option-row').click());
  assert.deepEqual(chosen, ['gpt-5.5']);
  await render(picked);
  await act(async () => window.dispatchEvent(key('Escape')));
  await press();
  assert.equal(list(), undefined);
  assert.deepEqual(
    [...document.querySelectorAll('.route-sheet-label')].map((node) => node.textContent),
    ['Model', 'Reasoning effort']
  );
});
