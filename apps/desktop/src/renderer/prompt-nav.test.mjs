import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  expose: [
    'Element',
    'HTMLElement',
    'Event',
    'MouseEvent',
    'KeyboardEvent',
    'WheelEvent',
    'MutationObserver',
    'navigator',
  ],
});
globalThis.ResizeObserver = window.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');
const { PaneKeyContext } = await import('./pane-key-context.ts');
const { pendingReaderPlace, voidReaderPlace } = await import('./transcript-list-reader-place.ts');
const { PromptNav } = await import('./prompt-nav.tsx');

const PANE = 'pane-1';
const SESSION = 'session-1';
/** A dot's size (desktop/prompt-nav.css). */
const DOT = 5;

/** `count` turns: each prompt (stored at `positionOf(n)`) followed by a reply row. */
function turns(count, text = (n) => `Prompt number ${n}`, positionOf = (i) => `p${i}`) {
  return Array.from({ length: count }, (_, i) => [
    {
      _tag: 'UserMessage',
      key: `u${i}`,
      turnKey: `t${i}`,
      attachedUser: false,
      item: setHistoryPositions({ kind: 'user', typed: true, text: text(i + 1) }, positionOf(i), positionOf(i)),
    },
    { _tag: 'AssistantPart', key: `a${i}`, turnKey: `t${i}`, item: { kind: 'assistant', text: 'ok' } },
  ]).flat();
}

const rect = (top, height = 0, left = 0) => ({ top, height, left, width: 0, right: left, bottom: top + height });

/** A conversation pane: the transcript's viewport, a composer field and the navigator, in one `.conversation`. */
async function mount(rows, { sessionId = '', before } = {}) {
  const pane = document.createElement('section');
  pane.className = 'conversation';
  const view = document.createElement('div');
  view.tabIndex = 0;
  const space = document.createElement('div');
  space.className = 'transcript-virtual-space';
  view.append(space);
  const composer = document.createElement('div');
  composer.className = 'composer-text-field';
  const field = document.createElement('textarea');
  composer.append(field);
  const shell = document.createElement('div');
  pane.append(view, shell, composer);
  document.body.append(pane);
  before?.({ view, space });
  const calls = { paused: 0, toEnd: 0 };
  const viewport = { current: view };
  const root = createRoot(shell);
  let shownRows = rows;
  let shownKey = SESSION;
  const render = () =>
    root.render(
      React.createElement(
        PaneKeyContext.Provider,
        { value: PANE },
        React.createElement(PromptNav, {
          rows: shownRows,
          viewport,
          sessionKey: shownKey,
          sessionId,
          liveEnd: true,
          pauseFollow: () => calls.paused++,
          toEnd: () => calls.toEnd++,
        })
      )
    );
  await act(async () => render());
  const hit = () => shell.querySelector('.prompt-nav-hit');
  return {
    view,
    space,
    field,
    calls,
    hit,
    nav: () => shell.querySelector('.prompt-nav'),
    list: () => shell.querySelector('.prompt-nav-list'),
    row: (index) => shell.querySelector(`.prompt-nav-row[data-index="${index}"]`),
    open: () => shell.querySelector('.prompt-nav')?.dataset.open === 'true',
    current: () => shell.querySelector('.prompt-nav-row[aria-current="true"]')?.dataset.index,
    /** Each dot's top on the rail. */
    dots: () => [...shell.querySelectorAll('.prompt-nav-mark')].map((node) => Number.parseFloat(node.style.top)),
    /** The dots lit as `state` (`active`, `hover`), by their place on the rail. */
    lit: (state) =>
      [...shell.querySelectorAll('.prompt-nav-mark')].flatMap((node, dot) => (node.dataset[state] ? [dot] : [])),
    railHeight: () => shell.querySelector('.prompt-nav-rail')?.style.getPropertyValue('--prompt-nav-rail-height'),
    /** Points at prompt `index` of `count` on a laid-out rail. */
    async pointAt(index, count) {
      const height = Number.parseFloat(this.railHeight());
      const node = hit();
      node.getBoundingClientRect = () => rect(100, height, 8);
      const clientY = 100 + DOT / 2 + (index / (count - 1)) * (height - DOT);
      await act(async () => node.dispatchEvent(new window.MouseEvent('mousemove', { bubbles: true, clientY })));
    },
    async click(node, init = { detail: 1 }) {
      await act(async () => node.dispatchEvent(new window.MouseEvent('click', { bubbles: true, ...init })));
    },
    async key(node, init) {
      const event = new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
      await act(async () => node.dispatchEvent(event));
      return event;
    },
    async update(next, sessionKey = shownKey) {
      shownRows = next;
      shownKey = sessionKey;
      await act(async () => render());
    },
    async scrollTo(top) {
      view.scrollTop = top;
      await act(async () => view.dispatchEvent(new window.Event('scroll')));
    },
    label: () => hit().getAttribute('aria-label'),
    async unmount() {
      await act(async () => root.unmount());
      pane.remove();
      voidReaderPlace(PANE, SESSION);
    },
  };
}
const placed = () => pendingReaderPlace(PANE, SESSION);

/** A drawn transcript row (the list's `.transcript-virtual-row-content`). */
function drawnRow(index, tag = 'UserMessage') {
  const node = document.createElement('div');
  node.className = 'transcript-virtual-row-content';
  node.dataset.index = String(index);
  node.dataset.tag = tag;
  return node;
}

test('picking a prompt opens the transcript at it, 20px under the top, and tints its bubble', async () => {
  const nav = await mount(turns(12));
  try {
    await nav.pointAt(3, 12);
    await nav.click(nav.row(3));
    assert.deepEqual(placed(), { position: 'p3', key: 'u3', top: 20 });
    assert.equal(nav.calls.paused, 1);
    assert.equal(nav.open(), false);
    // The list reads the prompt's row in after the jump: it is tinted once it is on the page.
    const drawn = drawnRow(6);
    await act(async () => nav.space.append(drawn));
    assert.equal(drawn.hasAttribute('data-prompt-landing'), true);
    assert.equal(nav.current(), '3');
  } finally {
    await nav.unmount();
  }
});
