// An OpenSelect menu's footer field (an inline entry row) keeps its own keys and hands focus back on close.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement', 'HTMLInputElement', 'Event', 'KeyboardEvent', 'MouseEvent', 'PointerEvent'],
});
dom.window.HTMLElement.prototype.scrollIntoView = () => {};
const { createRoot } = await import('react-dom/client');
const { OpenSelect } = await import('./OpenSelect.tsx');
test.after(() => dom.window.close());

const OPTIONS = [
  { value: 'gpt-5', label: 'gpt-5' },
  { value: 'gpt-6', label: 'gpt-6' },
];

/** A multi-select whose footer holds a pattern input that submits on its own Enter. */
async function mount(t) {
  const picked = [];
  const submitted = [];
  function Footer() {
    const [draft, setDraft] = React.useState('');
    return React.createElement('input', {
      'aria-label': 'Pattern',
      value: draft,
      onChange: (event) => setDraft(event.currentTarget.value),
      onKeyDown: (event) => {
        if (event.key === 'Enter') submitted.push(draft);
      },
    });
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () =>
    root.render(
      React.createElement(OpenSelect, {
        ariaLabel: 'Model',
        multiple: true,
        values: [],
        options: OPTIONS,
        onChange: (value) => picked.push(value),
        footer: React.createElement(Footer),
      })
    )
  );
  const trigger = document.querySelector('[role="combobox"]');
  await act(async () => trigger.click());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  const menu = () => document.getElementById(trigger.getAttribute('aria-controls'));
  const input = menu().querySelector('input');
  await act(async () => input.focus());
  return { trigger, menu, input, picked, submitted };
}

const key = (target, name) =>
  act(async () =>
    target.dispatchEvent(new window.KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true }))
  );

test("typing 'gpt-6*' and Enter in a footer input submits the input, not the active option", async (t) => {
  const { menu, input, picked, submitted } = await mount(t);
  assert.equal(document.activeElement, input, 'the footer input takes focus');
  const setValue = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set;
  for (const char of 'gpt-6*') {
    await key(input, char);
    await act(async () => {
      setValue.call(input, `${input.value}${char}`);
      input.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
  }
  for (const name of [' ', 'Home', 'End', 'ArrowLeft', 'ArrowRight']) await key(input, name);
  assert.equal(document.activeElement, input, 'type-ahead, Space, Home/End and Left/Right stay with the input');
  assert.equal(input.value, 'gpt-6*');
  await key(input, 'Enter');
  assert.deepEqual(submitted, ['gpt-6*']);
  assert.deepEqual(picked, [], 'no option was picked');
  assert.ok(menu(), 'the menu stays open');
  await key(input, 'ArrowDown');
  assert.equal(document.activeElement.getAttribute('role'), 'option', 'Down still walks into the options');
});

test('Escape in a footer input closes the menu and returns focus to the trigger', async (t) => {
  const { trigger, menu, input } = await mount(t);
  await key(input, 'Escape');
  assert.equal(menu(), null);
  assert.equal(document.activeElement, trigger);
});

test('a menu closed from outside while its footer input has focus returns focus to the trigger', async (t) => {
  const { trigger, menu } = await mount(t);
  await act(async () => document.body.dispatchEvent(new window.PointerEvent('pointerdown', { bubbles: true })));
  assert.equal(menu(), null);
  assert.equal(document.activeElement, trigger);
});
