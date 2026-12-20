// The fallback chain reorders by a lifted row the others slide aside for; a slot
// the dragged row may not take (Follow-Main below the top) is refused in view.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement'],
});
const { createRoot } = await import('react-dom/client');
const { RouteChainEditor } = await import('./RouteChainEditor.tsx');
test.after(() => dom.window.close());

const ROW = 56;
const models = [
  { provider: 'openai', model: 'gpt-5.1-codex', effortOptions: [] },
  { provider: 'openai-oauth', model: 'gpt-5.1-codex', effortOptions: [] },
  { provider: 'anthropic-oauth', model: 'claude-sonnet-4-5', effortOptions: [] },
];

async function mount(t, route) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const changes = [];
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () =>
    root.render(
      React.createElement(RouteChainEditor, {
        route,
        models,
        disabled: false,
        composerParity: false,
        label: 'Model',
        onChange: (next) => changes.push(next),
      })
    )
  );
  const rect = (top, height) => ({ top, height, bottom: top + height, left: 0, right: 300, width: 300, x: 0, y: top });
  host.querySelector('.route-chain-list').getBoundingClientRect = () => rect(0, ROW * 3);
  host.querySelectorAll('.route-chain-row').forEach((row, index) => {
    row.getBoundingClientRect = () => rect(ROW * index, ROW);
  });
  window.HTMLElement.prototype.setPointerCapture = () => {};
  window.HTMLElement.prototype.releasePointerCapture = () => {};
  const rows = () => [...host.querySelectorAll('.route-chain-row')];
  const grip = (index) => rows()[index].querySelector('.route-chain-handle');
  return { host, changes, rows, grip };
}

function pointer(type, clientY) {
  const event = new window.MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    clientY,
    button: 0,
    buttons: type === 'pointerup' ? 0 : 1,
  });
  Object.defineProperty(event, 'pointerId', { value: 1 });
  Object.defineProperty(event, 'pointerType', { value: 'mouse' });
  return event;
}
const fire = (node, event) => act(async () => node.dispatchEvent(event));
const lifted = (rows) => rows.map((row) => row.classList.contains('is-lifted'));
const shifts = (rows) => rows.map((row) => row.style.transform);

const chain = {
  provider: 'openai',
  model: 'gpt-5.1-codex',
  fallbacks: [
    { provider: 'openai-oauth', model: 'gpt-5.1-codex' },
    { provider: 'anthropic-oauth', model: 'claude-sonnet-4-5' },
  ],
};

test('a dragged chain row lifts, the rows it passes slide aside, and release saves the new order', async (t) => {
  const { host, changes, rows, grip } = await mount(t, chain);
  assert.equal(grip(2).dataset.dragHandle, 'grip touch');
  await fire(grip(2), pointer('pointerdown', ROW * 2 + 10));
  await fire(grip(2), pointer('pointermove', 10));
  assert.deepEqual(lifted(rows()), [false, false, true]);
  assert.ok(host.querySelector('.route-chain-editor').classList.contains('is-dragging'));
  assert.deepEqual(
    shifts(rows()),
    [`translateY(${ROW}px)`, `translateY(${ROW}px)`, `translateY(-${ROW * 2}px)`],
    'the passed rows slide down one row as the lifted one follows the pointer'
  );
  assert.equal(grip(2).dataset.dragging, 'true');
  assert.deepEqual(changes, [], 'nothing saves until release');
  await fire(grip(2), pointer('pointerup', 10));
  assert.deepEqual(changes, [
    {
      provider: 'anthropic-oauth',
      model: 'claude-sonnet-4-5',
      fallbacks: [
        { provider: 'openai', model: 'gpt-5.1-codex' },
        { provider: 'openai-oauth', model: 'gpt-5.1-codex' },
      ],
    },
  ]);
  assert.deepEqual(lifted(rows()), [false, false, false]);
  assert.deepEqual(shifts(rows()), ['', '', '']);
});

test('Follow-Main cannot leave the top: the slot shows refused and the drop saves nothing', async (t) => {
  const { changes, rows, grip } = await mount(t, {
    provider: 'default',
    model: 'main',
    fallbacks: [{ provider: 'openai-oauth', model: 'gpt-5.1-codex' }],
  });
  await fire(grip(0), pointer('pointerdown', 10));
  await fire(grip(0), pointer('pointermove', ROW + 10));
  assert.equal(grip(0).dataset.dragInvalid, '', 'the held grip shows not-allowed');
  assert.equal(rows()[1].style.transform, '', 'a refused slot moves no row aside');
  await fire(grip(0), pointer('pointerup', ROW + 10));
  assert.deepEqual(changes, []);
  assert.equal(grip(0).dataset.dragInvalid, undefined);

  await fire(grip(1), new window.KeyboardEvent('keydown', { key: 'ArrowUp', altKey: true, bubbles: true }));
  assert.deepEqual(changes, [], 'the keyboard is refused the same move');
});

test('Escape cancels a chain drag, and Alt+arrow moves a row one place', async (t) => {
  const { changes, rows, grip } = await mount(t, chain);
  await fire(grip(0), pointer('pointerdown', 10));
  await fire(grip(0), pointer('pointermove', ROW * 2 + 10));
  assert.deepEqual(shifts(rows()).slice(1), [`translateY(-${ROW}px)`, `translateY(-${ROW}px)`]);
  await fire(document.body, new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  assert.deepEqual(lifted(rows()), [false, false, false]);
  assert.deepEqual(shifts(rows()), ['', '', '']);
  await fire(grip(0), pointer('pointerup', ROW * 2 + 10));
  assert.deepEqual(changes, [], 'a cancelled drag saves nothing');

  await fire(grip(1), new window.KeyboardEvent('keydown', { key: 'ArrowDown', altKey: true, bubbles: true }));
  assert.deepEqual(changes, [
    {
      provider: 'openai',
      model: 'gpt-5.1-codex',
      fallbacks: [
        { provider: 'anthropic-oauth', model: 'claude-sonnet-4-5' },
        { provider: 'openai-oauth', model: 'gpt-5.1-codex' },
      ],
    },
  ]);
});
