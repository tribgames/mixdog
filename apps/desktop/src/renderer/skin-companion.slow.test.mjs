import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

// ---- The pet (drawn in the pet window) ---------------------------------------

async function mountPet(t, props = {}) {
  const dom = installTestDom(t, {
    rootId: 'root',
    expose: ['MouseEvent', 'KeyboardEvent', 'Event', 'HTMLElement'],
  });
  const { CompanionPet } = await import('./skin-companion-pet');
  const calls = {
    send: [],
    open: 0,
    menu: 0,
    drag: [],
    nudge: [],
    reset: 0,
    focus: [],
    dismiss: [],
    read: [],
    copy: [],
  };
  let current = {
    face: React.createElement('span', { className: 'skin-companion-face' }),
    bubble: { kind: 'idle' },
    collapsed: false,
    canSend: true,
    onOpen: () => calls.open++,
    onSend: async (text) => {
      calls.send.push(text);
      return true;
    },
    onDismiss: (key) => calls.dismiss.push(key),
    onMenu: () => calls.menu++,
    onDrag: (drag) => calls.drag.push(drag),
    onNudge: (dx, dy) => calls.nudge.push([dx, dy]),
    onReset: () => calls.reset++,
    onInputFocus: (open) => calls.focus.push(open),
    onRead: (key) => calls.read.push(key),
    onCopy: (key) => calls.copy.push(key),
    blurSignal: 0,
    ...props,
  };
  const render = (next = {}) => {
    current = { ...current, ...next };
    return act(async () => dom.root.render(React.createElement(CompanionPet, current)));
  };
  await render();
  const $ = (selector) => dom.document.querySelector(selector);
  const typeInto = (input, value) =>
    act(async () => {
      Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, 'value').set.call(input, value);
      input.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
    });
  const key = (target, init) =>
    act(async () => {
      target.dispatchEvent(new dom.window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init }));
    });
  return {
    ...dom,
    $,
    pet: () => $('.skin-companion'),
    mascot: () => $('.skin-companion-pet'),
    render,
    typeInto,
    key,
    calls,
  };
}

async function mountOverlay(t, { api = {}, query = '' } = {}) {
  const dom = installTestDom(t, {
    expose: ['MouseEvent', 'KeyboardEvent', 'Event', 'HTMLElement'],
    actEnvironment: false,
  });
  const calls = { interactive: [], focusInput: [], listened: new Set() };
  const events = dom.window.EventTarget.prototype;
  const { addEventListener } = events;
  events.addEventListener = function (type, ...rest) {
    if (this.id === 'root') calls.listened.add(type);
    return addEventListener.call(this, type, ...rest);
  };
  const noop = () => {};
  const page = { showView: null, readied: false };
  dom.window.mixdogPet = {
    onView: (listener) => {
      page.showView = listener;
      return noop;
    },
    onBlurred: () => noop,
    ready: () => {
      page.readied = true;
    },
    painted: noop,
    send: async () => true,
    open: noop,
    command: noop,
    area: noop,
    drag: noop,
    nudge: noop,
    reset: noop,
    read: noop,
    copy: noop,
    interactive: (on) => calls.interactive.push(on),
    focusInput: (open) => calls.focusInput.push(open),
    ...api,
  };
  await import(`./desktop-pet-main.tsx${query}`);
  const $ = (selector) => dom.document.querySelector(selector);
  return { dom, calls, page, $ };
}

test('the overlay window claims the pointer over the bot only; a system focus hands the keys to the bot', async (t) => {
  const { dom, calls, page, $ } = await mountOverlay(t);
  for (let wait = 0; wait < 200 && (!$('.skin-companion-pet') || !page.readied); wait += 1)
    await new Promise((r) => setTimeout(r, 10));
  const bot = $('.skin-companion-pet');
  assert.ok(bot && page.readied, 'the overlay drew the bot and attached its listeners');
  const move = (target) =>
    target.dispatchEvent(new dom.window.MouseEvent('mousemove', { bubbles: true, clientX: 256, clientY: 176 }));
  // A forwarded move over the bot claims the pointer; over the empty window it passes through again.
  move(bot);
  assert.deepEqual(calls.interactive, [true]);
  move($('.skin-companion'));
  assert.deepEqual(calls.interactive, [true, false]);
  // Focused by the system with nothing focused inside: the bot takes the keys.
  assert.equal(dom.document.activeElement, dom.document.body);
  const root = dom.document.documentElement;
  dom.document.dispatchEvent(new dom.window.KeyboardEvent('keydown', { bubbles: true, key: 'a' }));
  dom.window.dispatchEvent(new dom.window.Event('focus'));
  assert.equal(dom.document.activeElement, bot, 'Shift+F10 / Enter reach the bot');
  // ...without a ring: that focus was a script's, the key that switched windows was pressed elsewhere.
  assert.equal(root.dataset.petKeys, undefined, 'no ring on a window focus');
  // A real key in the overlay shows it; a press hides it again. (Shift+F10 on
  // the document: on the bot it would open the menu after this test ends.)
  dom.document.dispatchEvent(new dom.window.KeyboardEvent('keydown', { bubbles: true, key: 'F10', shiftKey: true }));
  assert.equal(root.dataset.petKeys, 'true', 'Shift+F10: ring');
  bot.dispatchEvent(new dom.window.MouseEvent('pointerdown', { bubbles: true }));
  assert.equal(root.dataset.petKeys, undefined, 'a press: no ring');
  bot.dispatchEvent(new dom.window.KeyboardEvent('keydown', { bubbles: true, key: 'Enter' }));
  assert.equal(root.dataset.petKeys, 'true', 'Enter: ring');
});

test('a refused quick message comes back into the input; no session, no input', async (t) => {
  const { $, mascot, render, typeInto } = await mountPet(t, { onSend: async () => false });
  await act(async () => mascot().click());
  await typeInto($('.skin-companion-quick input'), 'hello');
  await act(async () => $('.skin-companion-quick').requestSubmit());
  assert.equal($('.skin-companion-quick input').value, 'hello');
  await render({ canSend: false });
  assert.equal($('.skin-companion-quick'), null);
  assert.equal(mascot().hasAttribute('aria-expanded'), false);
  await act(async () => mascot().click());
  assert.equal($('.skin-companion-quick'), null);
});

test('IME: Enter or Esc while composing neither sends nor closes; the committed syllable sends once', async (t) => {
  const { $, mascot, calls, typeInto, key, window } = await mountPet(t);
  await act(async () => mascot().click());
  const input = $('.skin-companion-quick input');
  const compose = (type) => act(async () => input.dispatchEvent(new window.CompositionEvent(type, { bubbles: true })));
  await compose('compositionstart');
  await typeInto(input, '안녀');
  await typeInto(input, '안녕');
  // The IME's commit key: keydown Enter (isComposing / keyCode 229).
  const enter = new window.KeyboardEvent('keydown', {
    key: 'Enter',
    bubbles: true,
    cancelable: true,
    isComposing: true,
  });
  await act(async () => input.dispatchEvent(enter));
  assert.equal(enter.defaultPrevented, true, 'no implicit submit while composing');
  await act(async () => $('.skin-companion-quick').requestSubmit());
  assert.deepEqual(calls.send, [], 'a submit mid-composition is ignored');
  await key(input, { key: 'Escape', isComposing: true });
  assert.ok($('.skin-companion-quick'), 'Esc cancelling the IME does not close the input');
  assert.equal(input.value, '안녕', 'the controlled value keeps the composition');
  await compose('compositionend');
  const plain = new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
  await act(async () => input.dispatchEvent(plain));
  assert.equal(plain.defaultPrevented, false, 'after the commit Enter submits as usual');
  await act(async () => $('.skin-companion-quick').requestSubmit());
  assert.deepEqual(calls.send, ['안녕'], 'the last syllable is neither dropped nor doubled');
  assert.equal(input.value, '', 'sent: cleared, still open for the next line');
  assert.equal(window.document.activeElement, input);
});
