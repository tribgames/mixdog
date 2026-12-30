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

/** Opens the menu of a field filling a side panel of `width`, then its `row`: the sheet, and the pane it opened. */
async function openPane(width, row, { value = picked, top = 100 } = {}) {
  const panel = document.createElement('main');
  panel.className = 'workbench-side-panel';
  panel.getBoundingClientRect = rect(0, 0, width, 700);
  document.body.append(panel);
  const root = createRoot(panel);
  const props = { ariaLabel: 'Model', models, value, onChange() {} };
  await act(async () => root.render(React.createElement(ModelRouteEditor, props)));
  const field = panel.querySelector('.mx-pick-room button');
  field.getBoundingClientRect = rect(16, top, width - 32, 32);
  await act(async () => field.click());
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
  const { opened, sides } = await openPane(400, 0, { value: { provider: '', model: '' }, top: 600 });
  assert.equal(opened.drilled, true);
  assert.deepEqual(sides, ['below', 'above', '200px', '394px']);
});
