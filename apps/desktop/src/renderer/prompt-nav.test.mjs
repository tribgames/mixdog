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

const { heldInPlace, setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');
const { PaneKeyContext } = await import('./pane-key-context.ts');
const { openReaderPlace, pendingReaderPlace, voidReaderPlace } = await import('./transcript-list-reader-place.ts');
const { noteCarried } = await import('./list-carry.ts');
const { createWheelStepper, mergeStoredPrompts, navPrompts } = await import('./prompt-nav-model.ts');
const { PromptNav, promptStepOf } = await import('./prompt-nav.tsx');
const { setPromptRail } = await import('./prompt-rail-preference.ts');
const { GeneralPanel } = await import('./settings/general-panel.tsx');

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
    hovered: () => shell.querySelector('.prompt-nav-row[data-hover]')?.dataset.index,
    current: () => shell.querySelector('.prompt-nav-row[aria-current="true"]')?.dataset.index,
    numbers: () => [...shell.querySelectorAll('.prompt-nav-num')].map((node) => Number(node.textContent)),
    labels: () => [...shell.querySelectorAll('.prompt-nav-label')].map((node) => node.textContent),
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

const ALT_UP = { key: 'ArrowUp', altKey: true };
const ALT_DOWN = { key: 'ArrowDown', altKey: true };
const placed = () => pendingReaderPlace(PANE, SESSION);

/** A drawn transcript row (the list's `.transcript-virtual-row-content`). */
function drawnRow(index, tag = 'UserMessage') {
  const node = document.createElement('div');
  node.className = 'transcript-virtual-row-content';
  node.dataset.index = String(index);
  node.dataset.tag = tag;
  return node;
}

/** The callback of every ResizeObserver made from now to the end of the test. */
function resizeCallbacks(t) {
  const callbacks = [];
  const Observer = globalThis.ResizeObserver;
  globalThis.ResizeObserver = class extends Observer {
    constructor(callback) {
      super(callback);
      callbacks.push(callback);
    }
  };
  t.after(() => {
    globalThis.ResizeObserver = Observer;
  });
  return callbacks;
}

function installPointer(t, { touch }) {
  window.matchMedia = (query) => ({
    matches: touch && query === 'not all and (pointer: fine)',
    addEventListener() {},
    removeEventListener() {},
  });
  t.after(() => {
    delete window.matchMedia;
  });
}

const RAIL_KEY = 'mixdog.desktop.prompt-rail.v1';

/** Where no rail is drawn: a touch layout, or a desktop with the setting off. */
const RAILLESS = {
  'a touch layout': (t) => installPointer(t, { touch: true }),
  'the rail turned off': (t) => {
    installPointer(t, { touch: false });
    setPromptRail(false);
    t.after(() => setPromptRail(true));
  },
};

const wheel = (node, deltaY, deltaMode = 0) => {
  const event = new window.WheelEvent('wheel', { bubbles: true, cancelable: true, deltaY, deltaMode });
  node.dispatchEvent(event);
  return event;
};

test('no rail for a conversation with no prompt or only one', async () => {
  for (const rows of [[], turns(1)]) {
    const nav = await mount(rows);
    assert.equal(nav.nav(), null);
    await nav.unmount();
  }
});

test('a short conversation keeps a short rail and lists each prompt whole on one line', async () => {
  const nav = await mount(
    turns(5, (n) => (n === 3 ? '다크 모드에서\n  아이콘 대비가 낮아 보여요.' : `짧은 질문 ${n}`))
  );
  try {
    assert.equal(nav.railHeight(), '53px');
    assert.deepEqual(nav.dots(), [0, 12, 24, 36, 48]);
    assert.deepEqual(nav.numbers(), [1, 2, 3, 4, 5]);
    assert.equal(nav.labels()[2], '다크 모드에서 아이콘 대비가 낮아 보여요.');
    assert.equal(nav.open(), false);
    assert.equal(nav.hit().getAttribute('aria-expanded'), 'false');
    await nav.pointAt(2, 5);
    assert.equal(nav.open(), true);
    assert.equal(nav.hit().getAttribute('aria-expanded'), 'true');
    assert.equal(nav.hit().getAttribute('aria-controls'), nav.list().id);
    assert.equal(nav.hovered(), '2');
    assert.deepEqual(nav.lit('hover'), [2]);
    // The view stands at its end: the last prompt is the current one.
    assert.equal(nav.current(), '4');
    assert.deepEqual(nav.lit('active'), [4]);
  } finally {
    await nav.unmount();
  }
});

test('seven prompts are all listed; the eighth makes the list a seven-row window', async () => {
  const seven = await mount(turns(7));
  try {
    assert.deepEqual(seven.numbers(), [1, 2, 3, 4, 5, 6, 7]);
  } finally {
    await seven.unmount();
  }
  const eight = await mount(turns(8));
  try {
    assert.equal(eight.numbers().length, 7);
  } finally {
    await eight.unmount();
  }
});

test('a dot stands for each prompt up to seven, seven for any more, every one 12px from the next', async () => {
  for (const [count, dots] of [
    [2, 2],
    [3, 3],
    [7, 7],
    [8, 7],
    [18, 7],
    [100, 7],
  ]) {
    const nav = await mount(turns(count));
    try {
      assert.deepEqual(
        nav.dots(),
        Array.from({ length: dots }, (_, dot) => 12 * dot),
        `${count} prompts`
      );
      assert.equal(nav.railHeight(), `${12 * (dots - 1) + DOT}px`, `${count} prompts: the rail ends with its dots`);
      // The first dot is the first prompt and the last the last, however many stand between.
      await nav.pointAt(0, count);
      assert.deepEqual([nav.hovered(), nav.lit('hover')], ['0', [0]]);
      await nav.pointAt(count - 1, count);
      assert.deepEqual([nav.hovered(), nav.lit('hover')], [String(count - 1), [dots - 1]]);
    } finally {
      await nav.unmount();
    }
  }
});

test('pointing at a dot of a short conversation names its own prompt from edge to edge', async () => {
  const nav = await mount(turns(7));
  try {
    const node = nav.hit();
    node.getBoundingClientRect = () => rect(100, Number.parseFloat(nav.railHeight()));
    for (const [dot, top] of nav.dots().entries()) {
      for (const clientY of [100 + top, 100 + top + DOT]) {
        await act(async () => node.dispatchEvent(new window.MouseEvent('mousemove', { bubbles: true, clientY })));
        assert.equal(nav.hovered(), String(dot), `${clientY - 100}px down`);
      }
    }
  } finally {
    await nav.unmount();
  }
});

test('a long conversation lights the dot nearest a prompt, and centres the window on the prompt pointed at', async () => {
  const nav = await mount(turns(100));
  try {
    await nav.pointAt(64, 100);
    assert.deepEqual(nav.numbers(), [62, 63, 64, 65, 66, 67, 68]);
    assert.equal(nav.hovered(), '64');
    assert.deepEqual([nav.lit('hover'), nav.lit('active')], [[4], [6]]);
    await nav.pointAt(1, 100);
    assert.deepEqual(nav.numbers(), [1, 2, 3, 4, 5, 6, 7]);
    await nav.pointAt(99, 100);
    assert.deepEqual(nav.numbers(), [94, 95, 96, 97, 98, 99, 100]);
    // Moving over the list's own rows does not shift the window under the pointer.
    await act(async () => nav.row(95).dispatchEvent(new window.MouseEvent('mousemove', { bubbles: true })));
    assert.deepEqual(nav.numbers(), [94, 95, 96, 97, 98, 99, 100]);
    assert.equal(nav.hovered(), '95');
    await act(async () => nav.nav().dispatchEvent(new window.MouseEvent('mouseleave')));
    assert.equal(nav.open(), false);
  } finally {
    await nav.unmount();
  }
});

test('the wheel over the open list steps one prompt per notch and scrolls the window, not the transcript', async () => {
  const nav = await mount(turns(30));
  try {
    await nav.pointAt(10, 30);
    assert.deepEqual(nav.numbers(), [8, 9, 10, 11, 12, 13, 14]);
    let event;
    await act(async () => {
      event = wheel(nav.list(), 100);
    });
    assert.equal(event.defaultPrevented, true);
    assert.equal(nav.hovered(), '11');
    assert.deepEqual(nav.numbers(), [9, 10, 11, 12, 13, 14, 15]);
    await act(async () => {
      wheel(nav.list(), -3, 1);
      wheel(nav.list(), -3, 1);
    });
    assert.deepEqual(nav.numbers(), [7, 8, 9, 10, 11, 12, 13]);
    assert.equal(nav.open(), true);
  } finally {
    await nav.unmount();
  }
});

test('trackpad deltas add up to one step; a pause or a turn starts over', () => {
  const step = createWheelStepper();
  assert.equal(step({ deltaY: 20, deltaMode: 0, timeStamp: 0 }, 600), 0);
  assert.equal(step({ deltaY: 20, deltaMode: 0, timeStamp: 10 }, 600), 0);
  assert.equal(step({ deltaY: 20, deltaMode: 0, timeStamp: 20 }, 600), 1);
  assert.equal(step({ deltaY: 40, deltaMode: 0, timeStamp: 30 }, 600), 0);
  assert.equal(step({ deltaY: 40, deltaMode: 0, timeStamp: 500 }, 600), 0);
  assert.equal(step({ deltaY: -40, deltaMode: 0, timeStamp: 510 }, 600), 0);
  assert.equal(step({ deltaY: -10, deltaMode: 0, timeStamp: 520 }, 600), -1);
  assert.equal(step({ deltaY: 1, deltaMode: 2, timeStamp: 530 }, 600), 1);
});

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

test('the first prompt lands as far under the top as the rows above it allow', async () => {
  const nav = await mount(turns(5), {
    before: ({ space }) => {
      const first = drawnRow(0);
      space.getBoundingClientRect = () => rect(100);
      first.getBoundingClientRect = () => rect(108);
      space.append(first);
    },
  });
  try {
    await nav.pointAt(0, 5);
    await nav.click(nav.row(0));
    assert.deepEqual(placed(), { position: 'p0', key: 'u0', top: 8 });
  } finally {
    await nav.unmount();
  }
});

test('clicking the rail jumps to the prompt under the pointer; a prompt still sending takes the view to the end', async () => {
  const rows = turns(4);
  rows[6] = { ...rows[6], item: { kind: 'user', typed: true, text: 'sending' } };
  const nav = await mount(rows);
  try {
    await nav.pointAt(1, 4);
    const box = nav.hit().getBoundingClientRect();
    await nav.click(nav.hit(), { detail: 1, clientY: box.top + nav.dots()[1] });
    assert.deepEqual(placed(), { position: 'p1', key: 'u1', top: 20 });
    await nav.pointAt(3, 4);
    await nav.click(nav.row(3));
    assert.equal(nav.calls.toEnd, 1);
  } finally {
    await nav.unmount();
  }
});

test('Alt+Up steps back from the transcript and from the composer; another text field keeps the chord', async () => {
  const nav = await mount(turns(5));
  try {
    const other = document.createElement('textarea');
    nav.view.append(other);
    let event = await nav.key(other, ALT_UP);
    assert.equal(event.defaultPrevented, false);
    assert.equal(placed(), null);
    event = await nav.key(nav.view, ALT_UP);
    assert.equal(event.defaultPrevented, true);
    assert.deepEqual(placed(), { position: 'p3', key: 'u3', top: 20 });
    // Right after entering a conversation the composer has the focus: the chord steps from there too.
    await nav.key(nav.field, ALT_UP);
    assert.deepEqual(placed(), { position: 'p2', key: 'u2', top: 20 });
    await nav.key(nav.field, ALT_DOWN);
    assert.deepEqual(placed(), { position: 'p3', key: 'u3', top: 20 });
  } finally {
    await nav.unmount();
  }
});

test('the chord never reaches the transcript as a paging key', async () => {
  const nav = await mount(turns(5));
  const reached = [];
  const listen = (event) => reached.push(event.key);
  nav.view.addEventListener('keydown', listen);
  try {
    await nav.key(nav.view, ALT_UP);
    assert.deepEqual(reached, []);
    assert.deepEqual(placed(), { position: 'p3', key: 'u3', top: 20 });
  } finally {
    nav.view.removeEventListener('keydown', listen);
    await nav.unmount();
  }
});

test('a modifier pressed alone before the arrow keeps the prompt jumped to and its tint', async () => {
  const nav = await mount(turns(5));
  try {
    await nav.key(nav.view, ALT_UP);
    assert.deepEqual(placed(), { position: 'p3', key: 'u3', top: 20 });
    await nav.key(nav.view, { key: 'Alt', altKey: true });
    await nav.key(nav.view, { key: 'Meta', metaKey: true });
    const drawn = drawnRow(6);
    drawn.getBoundingClientRect = () => rect(300);
    await act(async () => nav.space.append(drawn));
    assert.equal(drawn.hasAttribute('data-prompt-landing'), true);
    await nav.key(nav.view, ALT_UP);
    assert.deepEqual(placed(), { position: 'p2', key: 'u2', top: 20 });
    await nav.key(nav.view, ALT_UP);
    assert.deepEqual(placed(), { position: 'p1', key: 'u1', top: 20 });
    // Any other move of the view, once the jump is put, lets it go: the next step reads the view (here, its end).
    voidReaderPlace(PANE, SESSION);
    await nav.scrollTo(0);
    await nav.key(nav.view, ALT_UP);
    assert.deepEqual(placed(), { position: 'p3', key: 'u3', top: 20 });
  } finally {
    await nav.unmount();
  }
});

test('after a click on the list, the chord keeps working', async () => {
  const nav = await mount(turns(8));
  try {
    await nav.pointAt(5, 8);
    await nav.click(nav.row(5));
    assert.deepEqual(placed(), { position: 'p5', key: 'u5', top: 20 });
    assert.equal(document.activeElement, nav.view);
    await nav.key(document.activeElement, ALT_UP);
    assert.deepEqual(placed(), { position: 'p4', key: 'u4', top: 20 });
    await nav.pointAt(1, 8);
    await nav.click(nav.hit(), { detail: 1, clientY: nav.hit().getBoundingClientRect().top });
    assert.deepEqual(placed(), { position: 'p0', key: 'u0', top: 0 });
    assert.equal(document.activeElement, nav.view);
    await nav.key(document.activeElement, ALT_DOWN);
    assert.deepEqual(placed(), { position: 'p1', key: 'u1', top: 20 });
  } finally {
    await nav.unmount();
  }
});

test('arrow keys on the focused rail move through the list; Enter jumps, Escape closes', async () => {
  const nav = await mount(turns(10));
  try {
    await act(async () => nav.hit().focus());
    assert.equal(nav.hovered(), '9');
    await nav.key(nav.hit(), { key: 'ArrowUp' });
    await nav.key(nav.hit(), { key: 'ArrowUp' });
    assert.equal(nav.hovered(), '7');
    await nav.key(nav.hit(), { key: 'Home' });
    assert.equal(nav.hovered(), '0');
    assert.deepEqual(nav.numbers(), [1, 2, 3, 4, 5, 6, 7]);
    await nav.key(nav.hit(), { key: 'End' });
    assert.deepEqual(nav.numbers(), [4, 5, 6, 7, 8, 9, 10]);
    await nav.key(nav.hit(), { key: 'ArrowUp' });
    await nav.click(nav.hit(), { detail: 0 });
    assert.deepEqual(placed(), { position: 'p8', key: 'u8', top: 20 });
    await act(async () => nav.hit().focus());
    await nav.key(nav.hit(), { key: 'ArrowDown' });
    assert.equal(nav.open(), true);
    await nav.key(nav.hit(), { key: 'Escape' });
    assert.equal(nav.open(), false);
  } finally {
    await nav.unmount();
  }
});

test('on macOS the chord is Cmd+Option+arrow', () => {
  const key = (init) => new window.KeyboardEvent('keydown', init);
  assert.equal(promptStepOf(key({ key: 'ArrowUp', altKey: true, metaKey: true }), true), -1);
  assert.equal(promptStepOf(key({ key: 'ArrowDown', altKey: true, metaKey: true }), true), 1);
  assert.equal(promptStepOf(key({ key: 'ArrowUp', altKey: true }), true), 0);
  assert.equal(promptStepOf(key({ key: 'ArrowUp', altKey: true, metaKey: true }), false), 0);
  assert.equal(promptStepOf(key({ key: 'ArrowUp', altKey: true, shiftKey: true }), false), 0);
});

test('the rail fits the gutter it measures: a narrow one collapses it to an edge strip', async () => {
  const withGutter = (left, pad) => ({
    before: ({ view, space }) => {
      view.getBoundingClientRect = () => rect(0);
      const reply = drawnRow(1, 'AssistantPart');
      reply.style.paddingLeft = `${pad}px`;
      reply.getBoundingClientRect = () => rect(0, 0, left);
      space.append(reply);
    },
  });
  // The rail is 36px wide: a 36px gutter holds it whole.
  const wide = await mount(turns(5), withGutter(0, 36));
  try {
    assert.equal(wide.nav().dataset.gutter, 'wide');
  } finally {
    await wide.unmount();
  }
  const narrow = await mount(turns(5), withGutter(0, 28));
  try {
    assert.equal(narrow.nav().dataset.gutter, 'narrow');
    assert.equal(narrow.nav().style.getPropertyValue('--prompt-nav-gutter'), '28px');
  } finally {
    await narrow.unmount();
  }
  const none = await mount(turns(5), withGutter(-4, 0));
  try {
    assert.equal(none.nav().dataset.gutter, 'none');
  } finally {
    await none.unmount();
  }
});

test('a pane growing wider writes nothing to a rail that already fits its gutter', async (t) => {
  const resized = resizeCallbacks(t);
  const reply = drawnRow(1, 'AssistantPart');
  reply.style.paddingLeft = '60px';
  const nav = await mount(turns(5), {
    before: ({ view, space }) => {
      view.getBoundingClientRect = () => rect(0);
      reply.getBoundingClientRect = () => rect(0);
      space.append(reply);
    },
  });
  try {
    const written = [];
    new window.MutationObserver((records) => written.push(...records)).observe(nav.nav(), { attributes: true });
    for (const gutter of [64, 68, 72]) {
      reply.style.paddingLeft = `${gutter}px`;
      await act(async () => {
        for (const callback of resized) callback([]);
      });
    }
    assert.deepEqual(
      written.map((record) => record.attributeName),
      []
    );
    assert.equal(nav.nav().dataset.gutter, 'wide');
  } finally {
    await nav.unmount();
  }
});

test('a blank row is not measured as the gutter, and a skin change measures it again', async () => {
  const reply = drawnRow(3, 'AssistantPart');
  const nav = await mount(turns(5), {
    before: ({ view, space }) => {
      view.getBoundingClientRect = () => rect(0);
      // An agent chat's tool round: drawn as nothing, with no inset.
      const blank = drawnRow(1, 'AssistantPart');
      blank.dataset.blank = 'true';
      blank.style.paddingLeft = '0px';
      reply.style.paddingLeft = '44px';
      space.append(blank, reply);
    },
  });
  try {
    assert.equal(nav.nav().dataset.gutter, 'wide');
    reply.style.paddingLeft = '28px';
    await act(async () => document.documentElement.setAttribute('data-mixdog-skin', 'paper'));
    assert.equal(nav.nav().dataset.gutter, 'narrow');
  } finally {
    document.documentElement.removeAttribute('data-mixdog-skin');
    await nav.unmount();
  }
});

test('only the root attributes that move the gutter measure it again', async () => {
  const root = document.documentElement;
  const reply = drawnRow(1, 'AssistantPart');
  let reads = 0;
  const nav = await mount(turns(5), {
    before: ({ view, space }) => {
      view.getBoundingClientRect = () => rect(0);
      reply.getBoundingClientRect = () => {
        reads++;
        return rect(0);
      };
      space.append(reply);
    },
  });
  const readsOf = async (write) => {
    reads = 0;
    await act(async () => write());
    return reads;
  };
  try {
    assert.equal(await readsOf(() => root.setAttribute('data-mixdog-motion', 'paused')), 0);
    assert.equal(await readsOf(() => root.setAttribute('data-mixdog-mobile-tabs', '')), 1);
    assert.equal(await readsOf(() => root.style.setProperty('--mx-scrollbar-gutter', '0px')), 1);
  } finally {
    for (const name of ['data-mixdog-motion', 'data-mixdog-mobile-tabs', 'style']) root.removeAttribute(name);
    await nav.unmount();
  }
});

test('a layout switched to before any of its rows is drawn is measured on the first one drawn', async (t) => {
  const resized = resizeCallbacks(t);
  const reply = (pad) => {
    const node = drawnRow(1, 'AssistantPart');
    node.style.paddingLeft = `${pad}px`;
    return node;
  };
  const coding = reply(44);
  const nav = await mount(turns(5), { before: ({ space }) => space.append(coding) });
  try {
    assert.equal(nav.nav().dataset.gutter, 'wide');
    coding.remove();
    await nav.update(turns(4), 'agent-chat');
    await act(async () => resized.at(-1)());
    assert.equal(nav.nav().dataset.gutter, 'wide', 'the gutter shown stays until there is one to measure');
    // An agent chat's row is drawn blank until it has a text to show.
    const chat = reply(28);
    chat.dataset.blank = 'true';
    await act(async () => nav.space.append(chat));
    assert.equal(nav.nav().dataset.gutter, 'wide');
    await act(async () => delete chat.dataset.blank);
    assert.equal(nav.nav().dataset.gutter, 'narrow');
  } finally {
    await nav.unmount();
  }
});

test('the whole conversation is listed from the stored prompts, and one not held is read in on a jump', async () => {
  // 250 stored prompts, newest first in pages of 200; the rows hold the last five.
  const stored = Array.from({ length: 250 }, (_, i) => ({ position: `s${i}`, text: `stored ${i + 1}` })).reverse();
  const asked = [];
  const answers = [];
  window.mixdogDesktop = {
    listRewindTargets(sessionId, options) {
      asked.push([sessionId, options]);
      const answer = Promise.resolve(
        options.cursor ? { data: stored.slice(200) } : { data: stored.slice(0, 200), nextCursor: 'o:50' }
      );
      answers.push(answer);
      return answer;
    },
  };
  const nav = await mount(
    turns(
      5,
      (n) => `held ${245 + n}`,
      (i) => `s${245 + i}`
    ),
    { sessionId: 'thread-1' }
  );
  try {
    await act(async () => {
      await answers[0];
      await answers[1];
    });
    assert.deepEqual(asked, [
      ['thread-1', { limit: 200 }],
      ['thread-1', { cursor: 'o:50', limit: 200 }],
    ]);
    assert.equal(nav.dots().length, 7);
    // The view stands at the live end: the newest prompt is the one being read.
    assert.equal(nav.hit().getAttribute('aria-label'), 'Jump to message: held 250');
    await nav.pointAt(10, 250);
    assert.deepEqual(nav.numbers(), [8, 9, 10, 11, 12, 13, 14]);
    assert.equal(nav.labels()[3], 'stored 11');
    await nav.click(nav.row(10));
    assert.deepEqual(placed(), { position: 's10', top: 20 });
    // The held rows stand in for their stored prompts, keyed as drawn.
    await nav.pointAt(249, 250);
    assert.deepEqual(nav.labels().slice(-2), ['held 249', 'held 250']);
    await nav.click(nav.row(248));
    assert.deepEqual(placed(), { position: 's248', key: 'u3', top: 20 });
  } finally {
    await nav.unmount();
    window.mixdogDesktop = undefined;
  }
});

test('a prompt sent or taken back reads the stored prompts again only down to one known before', async (t) => {
  // 450 stored prompts, oldest first, listed newest first in pages; the rows hold the last three.
  let stored = Array.from({ length: 450 }, (_, i) => ({ position: `s${i}`, text: `stored ${i + 1}` }));
  const asked = [];
  window.mixdogDesktop = {
    async listRewindTargets(_, { cursor, limit }) {
      const end = cursor ? Number(cursor) : stored.length;
      const start = Math.max(0, end - limit);
      asked.push(end);
      const data = stored.slice(start, end).reverse();
      return start > 0 ? { data, nextCursor: String(start) } : { data };
    },
  };
  t.after(() => {
    window.mixdogDesktop = undefined;
  });
  const heldFrom = (first, count) =>
    turns(
      count,
      (n) => `held ${first + n}`,
      (i) => `s${first + i}`
    );
  const nav = await mount(heldFrom(447, 3), { sessionId: 'thread-1' });
  const listsAt = async (index, count) => {
    await nav.pointAt(index, count);
    return [nav.numbers()[3], nav.labels()[3]];
  };
  try {
    await act(async () => {});
    assert.deepEqual(asked.splice(0), [450, 250, 50], 'opened: the whole conversation');
    stored = [...stored, { position: 's450', text: 'stored 451' }];
    await nav.update(heldFrom(447, 4));
    await act(async () => {});
    assert.deepEqual(asked.splice(0), [451], 'a prompt sent: the newest page');
    assert.deepEqual(await listsAt(10, 451), [11, 'stored 11']);
    assert.deepEqual(await listsAt(300, 451), [301, 'stored 301']);
    assert.equal(nav.label(), 'Jump to message: stored 301');
    // An undo of more than a page.
    stored = stored.slice(0, 220);
    await nav.update(heldFrom(217, 3));
    await act(async () => {});
    assert.deepEqual(asked.splice(0), [220], 'prompts taken back: the newest page left');
    assert.deepEqual(await listsAt(10, 220), [11, 'stored 11']);
    assert.deepEqual(await listsAt(200, 220), [201, 'stored 201']);
  } finally {
    await nav.unmount();
  }
});

/** A scrolling viewport: content 5000px tall in a view 500px tall, its rows placed at content offsets. */
function scroller({ view, space }, rowsAt) {
  let scrollTop = 0;
  Object.defineProperty(view, 'scrollTop', {
    configurable: true,
    get: () => scrollTop,
    set: (value) => {
      scrollTop = value;
    },
  });
  Object.defineProperty(view, 'scrollHeight', { configurable: true, value: 5000 });
  Object.defineProperty(view, 'clientHeight', { configurable: true, value: 500 });
  view.getBoundingClientRect = () => rect(0);
  space.getBoundingClientRect = () => rect(-scrollTop);
  for (const [index, top] of rowsAt) {
    const drawn = drawnRow(index);
    drawn.getBoundingClientRect = () => rect(top - scrollTop);
    space.append(drawn);
  }
}

/** Jumps to prompt #10 (row 18, 1000px down) and lets the list put it 20px under the top (scrolled to 980). */
async function jumpedToTen(rowsAt = [[18, 1000]]) {
  const nav = await mount(turns(12), { before: (dom) => scroller(dom, rowsAt) });
  await nav.pointAt(9, 12);
  await nav.click(nav.row(9));
  assert.deepEqual(placed(), { position: 'p9', key: 'u9', top: 20 });
  // While the jump is still being put, its moves keep it.
  await nav.scrollTo(500);
  assert.equal(nav.label(), 'Jump to message: Prompt number 10');
  voidReaderPlace(PANE, SESSION);
  await nav.scrollTo(980);
  assert.equal(nav.label(), 'Jump to message: Prompt number 10');
  return nav;
}

test('the jump to latest after a jump lets the jumped-to prompt go', async () => {
  const nav = await jumpedToTen();
  try {
    await nav.scrollTo(4500);
    assert.equal(nav.label(), 'Jump to message: Prompt number 12');
    await nav.key(nav.view, ALT_UP);
    assert.deepEqual(placed(), { position: 'p10', key: 'u10', top: 20 });
  } finally {
    await nav.unmount();
  }
});

test('a prompt sent after a jump lets the jumped-to prompt go', async () => {
  const nav = await jumpedToTen();
  try {
    await nav.update(turns(13));
    await nav.scrollTo(4500);
    await nav.key(nav.view, ALT_UP);
    assert.deepEqual(placed(), { position: 'p11', key: 'u11', top: 20 });
  } finally {
    await nav.unmount();
  }
});

test('a find match opened after a jump lets the jumped-to prompt go', async () => {
  const nav = await jumpedToTen([
    [18, 1000],
    [6, 300],
  ]);
  try {
    openReaderPlace(PANE, SESSION, { position: 'p3', key: 'u3', top: 'center', find: 'number' });
    await nav.scrollTo(280);
    assert.equal(nav.label(), 'Jump to message: Prompt number 4');
    await nav.key(nav.view, ALT_UP);
    assert.deepEqual(placed(), { position: 'p2', key: 'u2', top: 20 });
  } finally {
    await nav.unmount();
  }
});

test('a jump the view end cuts short still counts as put: each step moves on from it', async () => {
  const nav = await mount(turns(12), { before: (dom) => scroller(dom, [[20, 4900]]) });
  try {
    await nav.pointAt(10, 12);
    await nav.click(nav.row(10));
    voidReaderPlace(PANE, SESSION);
    // 4880 is past the end (4500): the row stands lower than asked.
    await nav.scrollTo(4500);
    assert.equal(nav.label(), 'Jump to message: Prompt number 11');
    await nav.key(nav.view, ALT_UP);
    assert.deepEqual(placed(), { position: 'p9', key: 'u9', top: 20 });
  } finally {
    await nav.unmount();
  }
});

test('a prompt sent while a jump sits at the view end lets the jumped-to prompt go though nothing scrolls', async () => {
  const nav = await mount(turns(12), { before: (dom) => scroller(dom, [[20, 4900]]) });
  try {
    await nav.pointAt(10, 12);
    await nav.click(nav.row(10));
    voidReaderPlace(PANE, SESSION);
    await nav.scrollTo(4500);
    await nav.update(turns(13));
    await nav.key(nav.view, ALT_UP);
    assert.deepEqual(placed(), { position: 'p11', key: 'u11', top: 20 });
  } finally {
    await nav.unmount();
  }
});

test('rows holding no prompt at the live end read as the latest prompt', async () => {
  const stored = Array.from({ length: 5 }, (_, i) => ({ position: `s${i}`, text: `stored ${i + 1}` })).reverse();
  let answer;
  window.mixdogDesktop = {
    listRewindTargets() {
      answer = Promise.resolve({ data: stored });
      return answer;
    },
  };
  // A long turn's tail: replies and tool rounds, its prompt above the rows held.
  const tail = Array.from({ length: 3 }, (_, i) => ({
    _tag: 'AssistantPart',
    key: `a${i}`,
    turnKey: 't',
    item: { kind: 'assistant', text: 'working' },
  }));
  const nav = await mount(tail, { sessionId: 'thread-1' });
  try {
    await act(async () => {
      await answer;
    });
    assert.equal(nav.label(), 'Jump to message: stored 5');
    await nav.key(nav.view, ALT_UP);
    assert.deepEqual(placed(), { position: 's3', top: 20 });
  } finally {
    await nav.unmount();
    window.mixdogDesktop = undefined;
  }
});

test('a held prompt the store does not list keeps its place beside the held prompt before it', () => {
  const stored = ['p0', 'p1', 'p2', 'p3'].map((position) => ({ position, text: position }));
  const held = (entries) => entries.map(([key, position], rowIndex) => ({ key, rowIndex, position, label: key }));
  const keys = (merged) => merged.map((prompt) => prompt.key);
  // A steered prompt ending a stretch read from history stays after the prompt before it, not at the end.
  assert.deepEqual(
    keys(
      mergeStoredPrompts(
        held([
          ['u1', 'p1'],
          ['steer', 'q'],
        ]),
        stored
      )
    ),
    ['stored:p0', 'u1', 'steer', 'stored:p2', 'stored:p3']
  );
  // With no held prompt before it, it goes before the one after it.
  assert.deepEqual(
    keys(
      mergeStoredPrompts(
        held([
          ['steer', 'q'],
          ['u2', 'p2'],
        ]),
        stored
      )
    ),
    ['stored:p0', 'stored:p1', 'steer', 'u2', 'stored:p3']
  );
  // A prompt still sending follows the newest.
  assert.deepEqual(
    keys(
      mergeStoredPrompts(
        held([
          ['u3', 'p3'],
          ['sending', undefined],
        ]),
        stored
      )
    ),
    ['stored:p0', 'stored:p1', 'stored:p2', 'u3', 'sending']
  );
});

const NOTHING = { reads: 0, observers: 0, requests: 0 };

/** Counts the layout reads, the observers made and the prompt pages asked for. */
function countPageWork(t) {
  const counts = { ...NOTHING };
  const undo = [];
  const replace = (target, name, descriptor) => {
    const own = Object.getOwnPropertyDescriptor(target, name);
    Object.defineProperty(target, name, { configurable: true, ...descriptor(own) });
    undo.push(() => (own ? Object.defineProperty(target, name, own) : delete target[name]));
  };
  for (const name of ['scrollHeight', 'scrollTop', 'clientHeight', 'offsetWidth', 'offsetHeight']) {
    const owner = name.startsWith('offset') ? window.HTMLElement.prototype : window.Element.prototype;
    replace(owner, name, (own) => ({
      get() {
        counts.reads += 1;
        return own.get.call(this);
      },
      set: own.set,
    }));
  }
  replace(window.Element.prototype, 'getBoundingClientRect', (own) => ({
    value() {
      counts.reads += 1;
      return own.value.call(this);
    },
  }));
  replace(window, 'getComputedStyle', (own) => ({
    value(...args) {
      counts.reads += 1;
      return own.value.apply(window, args);
    },
  }));
  for (const name of ['ResizeObserver', 'MutationObserver']) {
    replace(globalThis, name, (own) => ({
      value: class extends own.value {
        constructor(...args) {
          super(...args);
          counts.observers += 1;
        }
      },
    }));
  }
  const newestFirst = ['p4', 'p3', 'p2', 'p1', 'p0'].map((position) => ({ position, text: `stored ${position}` }));
  window.mixdogDesktop = {
    listRewindTargets: async () => {
      counts.requests += 1;
      return { data: newestFirst };
    },
  };
  t.after(() => {
    for (const back of undo.reverse()) back();
    window.mixdogDesktop = undefined;
  });
  return { counts, reset: () => Object.assign(counts, NOTHING) };
}

/** The rows as a streamed delta leaves them: the reply being written is another row, the rest stay. */
const streamed = (rows, text) => [...rows.slice(0, -1), { ...rows.at(-1), item: { kind: 'assistant', text } }];

test('the prompts are read on from the rows a list left in place, and stay the same list while no prompt changes', () => {
  let read = 0;
  const rows = turns(4).map((row) => ({
    ...row,
    get item() {
      read += 1;
      return row.item;
    },
  }));
  const carried = (next, prior, kept) => {
    noteCarried(next, prior, kept);
    read = 0;
    return navPrompts(next);
  };
  const prompts = navPrompts(rows);
  assert.deepEqual(
    prompts.map(({ key, rowIndex }) => [key, rowIndex]),
    [0, 1, 2, 3].map((n) => [`u${n}`, 2 * n])
  );
  const grown = streamed(rows, 'ok then');
  assert.equal(carried(grown, rows, 7), prompts);
  assert.equal(read, 0, 'no row left in place is read');
  const [sent] = turns(5).slice(8);
  const longer = carried([...grown, sent], grown, 8);
  assert.deepEqual(longer, [...prompts, { key: 'u4', rowIndex: 8, position: 'p4', label: 'Prompt number 5' }]);
  // An undo takes the last two turns away.
  assert.deepEqual(
    carried(grown.slice(0, 4), [...grown], 4),
    prompts.slice(0, 2),
    'a list that was not read is read whole'
  );
  assert.deepEqual(carried(rows.slice(0, 4), rows, 4), prompts.slice(0, 2));
  assert.equal(prompts.length, 4, 'a list given out stays as it was');
});

for (const layout of ['the rail', ...Object.keys(RAILLESS)])
  test(`${layout}: a prompt stored while its row stays as drawn is jumped to at once and listed once`, async (t) => {
    const railless = layout in RAILLESS;
    if (railless) RAILLESS[layout](t);
    else installPointer(t, { touch: false });
    const data = ['p3', 'p2', 'p1', 'p0'].map((position) => ({ position, text: `stored ${position}` }));
    let asked = 0;
    // The rail lists the prompt once without waiting for the next read.
    window.mixdogDesktop = {
      listRewindTargets: () => (asked++ && !railless ? new Promise(() => {}) : Promise.resolve({ data })),
    };
    t.after(() => {
      window.mixdogDesktop = undefined;
    });
    const sent = { kind: 'user', typed: true, text: 'Prompt number 4' };
    const rows = [...turns(3), { _tag: 'UserMessage', key: 'u3', turnKey: 't3', attachedUser: false, item: sent }];
    const nav = await mount(rows, { sessionId: 'thread-1' });
    try {
      // The prompts are read once while the last one is still sending.
      await nav.key(nav.view, ALT_UP);
      assert.deepEqual(placed(), { position: 'p2', key: 'u2', top: 20 });
      assert.equal(heldInPlace(setHistoryPositions({ ...sent }, 'p3', 'p3'), sent), sent);
      await nav.key(nav.view, ALT_DOWN);
      assert.equal(nav.calls.toEnd, 0, 'before anything is rendered again');
      assert.deepEqual(placed(), { position: 'p3', key: 'u3', top: 20 });

      const reply = { _tag: 'AssistantPart', key: 'a3', turnKey: 't3', item: { kind: 'assistant', text: 'o' } };
      const next = [...rows, reply];
      noteCarried(next, rows, rows.length);
      await nav.update(next);
      const listed = ['Prompt number 1', 'Prompt number 2', 'Prompt number 3', 'Prompt number 4'];
      assert.deepEqual(nav.labels(), railless ? [] : listed);
      await nav.key(nav.view, ALT_UP);
      assert.deepEqual(placed(), { position: 'p2', key: 'u2', top: 20 });
      await nav.key(nav.view, ALT_DOWN);
      assert.deepEqual(placed(), { position: 'p3', key: 'u3', top: 20 });
      assert.equal(nav.calls.toEnd, 0);
    } finally {
      await nav.unmount();
    }
  });

test('a streamed delta reads no layout and keeps the observers; a new prompt, a scroll and a resize read again', async (t) => {
  const work = countPageWork(t);
  const resized = resizeCallbacks(t);
  let rows = turns(5);
  const nav = await mount(rows, {
    before: ({ space }) => {
      const reply = drawnRow(1, 'AssistantPart');
      reply.style.paddingLeft = '44px';
      space.append(reply);
    },
  });
  try {
    assert.equal(nav.nav().dataset.gutter, 'wide', 'measured as it came');
    work.reset();
    for (const text of ['ok', 'ok then', 'ok then, on']) {
      const next = streamed(rows, text);
      if (text !== 'ok then') noteCarried(next, rows, rows.length - 1);
      rows = next;
      await nav.update(rows);
    }
    assert.deepEqual(work.counts, NOTHING, 'deltas, carried on from the rows before or not');

    work.reset();
    await nav.scrollTo(10);
    assert.ok(work.counts.reads > 0, 'a scroll reads the prompt the reader is at');
    work.reset();
    await act(async () => resized.at(-1)());
    assert.ok(work.counts.reads > 0, 'a resize measures the gutter');
    work.reset();
    await nav.update(turns(6));
    assert.ok(work.counts.reads > 0, 'a prompt sent reads the prompt the reader is at');
    assert.equal(work.counts.observers, 0, 'with the observers it has');
    assert.equal(nav.current(), '5');
  } finally {
    await nav.unmount();
  }
});

for (const layout of Object.keys(RAILLESS))
  test(`${layout} mounts no rail: nothing is read, observed or asked for until Alt+Up/Down is pressed, which still jumps`, async (t) => {
    RAILLESS[layout](t);
    const work = countPageWork(t);
    // The rows held are the last three turns; the conversation has two prompts before them.
    const tail = (text) => streamed(turns(5).slice(4), text);
    const nav = await mount(tail('o'), { sessionId: 'thread-1', before: (dom) => scroller(dom, [[0, 1000]]) });
    try {
      assert.equal(nav.nav(), null);
      for (const text of ['ok', 'ok then']) await nav.update(tail(text));
      for (const top of [100, 2000, 4500]) await nav.scrollTo(top);
      await nav.update([...tail('ok then'), ...turns(6).slice(10)]);
      assert.deepEqual(work.counts, NOTHING, 'opened, streaming, scrolling and sending');
      await nav.update(tail('ok then'));

      // Two presses before the stored prompts arrive are two steps.
      const press = () => new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...ALT_UP });
      const first = press();
      await act(async () => {
        nav.field.dispatchEvent(first);
        nav.view.dispatchEvent(press());
      });
      assert.equal(first.defaultPrevented, true);
      assert.deepEqual(placed(), { position: 'p2', key: 'u2', top: 20 });
      assert.equal(work.counts.requests, 1);
      await nav.key(nav.view, ALT_UP);
      assert.deepEqual(placed(), { position: 'p1', top: 20 }, 'and on to a prompt the rows do not hold');
      await nav.key(nav.view, ALT_DOWN);
      assert.deepEqual(placed(), { position: 'p2', key: 'u2', top: 20 });
      assert.equal(work.counts.requests, 1, 'the stored prompts are kept while the newest is the same');
    } finally {
      await nav.unmount();
    }
  });

/** Settings › General, and its "Message list" row. */
async function mountSettings() {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () =>
    root.render(React.createElement(GeneralPanel, { data: {}, pending: '', run: async () => ({}) }))
  );
  const group = [...host.querySelectorAll('.settings-group')].find(
    (node) => node.querySelector('h3')?.textContent === 'Conversation'
  );
  return {
    titles: () => [...group.querySelectorAll('.mixdog-settings__row-title')].map((node) => node.textContent),
    row: () => group.querySelector('.mixdog-settings__row:last-child'),
    toggle: () => group.querySelector('input[aria-label="Message list"]'),
    async unmount() {
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

test('Settings › General › Message list: on by default, it takes the rail off an open pane and puts it back at once', async (t) => {
  window.localStorage.removeItem(RAIL_KEY);
  installPointer(t, { touch: false });
  t.after(() => setPromptRail(true));
  const settings = await mountSettings();
  const nav = await mount(turns(5));
  try {
    assert.deepEqual(settings.titles(), [
      'Reply style',
      'Confirm question answers',
      'Suggest the next message',
      'Message list',
    ]);
    assert.equal(
      settings.row().querySelector('.mixdog-settings__row-desc')?.textContent,
      'Shows where your messages are as dots beside the chat.'
    );
    assert.equal(settings.toggle().checked, true);
    assert.equal(nav.dots().length, 5);

    await act(async () => settings.toggle().click());
    assert.equal(window.localStorage.getItem(RAIL_KEY), 'off');
    assert.deepEqual([nav.nav(), nav.list()], [null, null]);
    await nav.key(nav.field, ALT_UP);
    assert.deepEqual(placed(), { position: 'p3', key: 'u3', top: 20 });

    await act(async () => settings.toggle().click());
    assert.equal(window.localStorage.getItem(RAIL_KEY), 'on');
    assert.equal(nav.dots().length, 5);

    // Another window of the app turned it off.
    window.localStorage.setItem(RAIL_KEY, 'off');
    await act(async () => window.dispatchEvent(new window.StorageEvent('storage', { key: RAIL_KEY })));
    assert.equal(nav.nav(), null);
    assert.equal(settings.toggle().checked, false);
  } finally {
    await nav.unmount();
    await settings.unmount();
  }
});

test('a touch layout, which never draws the rail, is not offered the setting', async (t) => {
  installPointer(t, { touch: true });
  const settings = await mountSettings();
  try {
    assert.deepEqual(settings.titles(), ['Reply style', 'Confirm question answers', 'Suggest the next message']);
  } finally {
    await settings.unmount();
  }
});
