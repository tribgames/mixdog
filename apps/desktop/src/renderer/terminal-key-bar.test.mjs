import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  expose: ['HTMLElement', 'Event', 'MouseEvent'],
});

const { TerminalKeyBar } = await import('./TerminalKeyBar.tsx');
const { StickyModifiers, applyTerminalModifiers, terminalBarSequence } = await import('./terminal-key-bar.ts');

test('the key bar keeps terminal focus, arms sticky modifiers and sends sequences', async () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const modifiers = new StickyModifiers();
  const sent = [];
  // Same shape as TerminalPane's sendToPty: modifiers apply to every input.
  const send = (data) => sent.push(applyTerminalModifiers(data, modifiers.take()));
  const press = (name) => document.querySelector(`[data-key="${name}"]`);
  try {
    await act(async () =>
      root.render(React.createElement(TerminalKeyBar, { modifiers, onKey: (key) => send(terminalBarSequence(key)) }))
    );
    const textarea = document.createElement('textarea');
    document.body.append(textarea);
    textarea.focus();
    for (const name of ['esc', 'tab', 'ctrl', 'alt', 'up', 'down', 'left', 'right', 'ctrl-c']) {
      const down = new dom.window.Event('pointerdown', { bubbles: true, cancelable: true });
      press(name).dispatchEvent(down);
      assert.equal(down.defaultPrevented, true, `${name} pointerdown must not move focus`);
    }
    assert.equal(document.activeElement, textarea);

    await act(async () => press('esc').click());
    await act(async () => press('tab').click());
    await act(async () => press('ctrl-c').click());
    await act(async () => press('up').click());
    assert.deepEqual(sent, ['\x1b', '\t', '\x03', '\x1b[A']);

    await act(async () => press('ctrl').click());
    assert.equal(press('ctrl').getAttribute('aria-pressed'), 'true');
    assert.equal(press('alt').getAttribute('aria-pressed'), 'false');
    // The next typed key (via the same path) consumes the armed Ctrl.
    await act(async () => send('l'));
    assert.equal(sent.at(-1), '\x0c');
    assert.equal(press('ctrl').getAttribute('aria-pressed'), 'false');

    await act(async () => press('alt').click());
    await act(async () => press('ctrl').click());
    await act(async () => press('left').click());
    assert.equal(sent.at(-1), '\x1b[1;7D');
    await act(async () => send('x'));
    assert.equal(sent.at(-1), 'x');
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
