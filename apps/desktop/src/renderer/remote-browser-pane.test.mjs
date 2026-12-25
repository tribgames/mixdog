import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test, { afterEach, beforeEach } from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { openTabMenu, pickTabMenu } from './test-support/tab-menu.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['HTMLElement', 'KeyboardEvent', 'CustomEvent', 'navigator'],
});
// React's IE input polyfill runs on focus in this jsdom setup and needs these.
window.HTMLElement.prototype.attachEvent = function attachEvent(_name, handler) {
  this.propertyChange = handler;
};
window.HTMLElement.prototype.detachEvent = () => {};

const FRAME_MS = 16;

function createTestClock() {
  const drainOnce = () => new Promise((resolve) => setImmediate(resolve));
  const drain = async () => {
    await drainOnce();
    await drainOnce();
  };
  const startedAt = Date.now();
  const timers = new Map();
  let now = 0;
  let nextId = 1;
  const schedule = (callback, ms, args, every) => {
    const id = nextId++;
    const delay = Math.max(0, Number(ms) || 0);
    timers.set(id, { id, at: now + delay, callback, args, every: every ? Math.max(1, delay) : 0 });
    return id;
  };
  const cancel = (id) => {
    timers.delete(id);
  };
  const clock = {
    get now() {
      return now;
    },
    /** Drop every pending callback and put back what was replaced. */
    restore() {
      timers.clear();
      for (const [target, name, descriptor] of saved) {
        if (descriptor) Object.defineProperty(target, name, descriptor);
        else delete target[name];
      }
    },
    setTimeout: (callback, ms, ...args) => schedule(callback, ms, args, false),
    clearTimeout: cancel,
    setInterval: (callback, ms, ...args) => schedule(callback, ms, args, true),
    clearInterval: cancel,
    // A frame per FRAME_MS, as test-support/test-dom.mjs paces them.
    requestAnimationFrame: (callback) => schedule(() => callback(now), FRAME_MS, [], false),
    cancelAnimationFrame: cancel,
    async advance(ms) {
      const end = now + ms;
      await drain();
      for (;;) {
        let due = null;
        for (const timer of timers.values()) {
          if (timer.at <= end && (!due || timer.at < due.at || (timer.at === due.at && timer.id < due.id))) due = timer;
        }
        if (!due) break;
        now = Math.max(now, due.at);
        if (due.every) due.at += due.every;
        else timers.delete(due.id);
        due.callback(...due.args);
        await drain();
      }
      now = end;
    },
  };
  const timerNames = [
    'setTimeout',
    'clearTimeout',
    'setInterval',
    'clearInterval',
    'requestAnimationFrame',
    'cancelAnimationFrame',
  ];
  // Everything a test replaces: the timers here, and the bridge and interval
  // hooks `fakeApi` installs on the window.
  const saved = [
    ...[window, globalThis].flatMap((target) => timerNames.map((name) => [target, name])),
    [window, 'mixdogDesktop'],
    [Date, 'now'],
  ].map(([target, name]) => [target, name, Object.getOwnPropertyDescriptor(target, name)]);
  for (const target of [window, globalThis]) {
    for (const name of timerNames) target[name] = clock[name];
  }
  Date.now = () => startedAt + now;
  return clock;
}

const { default: RemoteBrowserPane, TOUCH_INDICATOR_MS } = await import('./RemoteBrowserPane.tsx');
const { createRemoteTouchController, DOUBLE_TAP_TIMEOUT_MS, TOUCH_LONG_PRESS_MS } = await import(
  './remote-browser-touch.ts'
);
const { STREAM_RENEW_MS } = await import('./use-remote-browser-stream.ts');
const { sheetWentBack } = await import('./touch-gestures.ts');
// The surface host imports its stylesheet; styles play no part here.
const cssStub = registerHooks({
  resolve: (specifier, context, nextResolve) =>
    specifier.endsWith('.css') ? { url: 'data:text/javascript,', shortCircuit: true } : nextResolve(specifier, context),
});
const { SessionBrowserParkingHost, SessionBrowserSlot, useSessionBrowserSurfaces } = await import(
  './session-browser-surfaces.tsx'
);
cssStub.deregister();
/** A fresh clock per test; panes a test left mounted are unmounted (on that
 *  clock) before everything it replaced is restored. */
let clock = null;
const mounted = new Set();
beforeEach(() => {
  clock = createTestClock();
});
afterEach(async () => {
  for (const pane of [...mounted]) await pane.unmount();
  clock.restore();
  clock = null;
});

/** Time passing, on the test clock. */
const wait = (ms = FRAME_MS) => clock.advance(ms);
/** One animation frame: coalesced input goes out, pending promises settle. */
const flush = () => act(async () => wait(FRAME_MS));

const streamFrame = (overrides = {}) => ({
  sessionId: 's',
  seq: 1,
  frameId: 'f',
  documentId: 'd1',
  url: 'https://example.test/',
  title: 'Page',
  loading: false,
  canGoBack: false,
  canGoForward: false,
  width: 100,
  height: 50,
  viewportWidth: 200,
  viewportHeight: 100,
  image: { mimeType: 'image/jpeg', data: 'AA==' },
  ...overrides,
});

function fakeApi() {
  const state = { streams: [], acks: [], controls: [], listener: null, renew: null };
  window.setInterval = (callback) => {
    state.renew = callback;
    return 1;
  };
  window.clearInterval = () => {
    state.renew = null;
  };
  window.mixdogDesktop = {
    remoteBrowserStream: async (sessionId, options) => {
      state.streams.push([sessionId, options]);
    },
    remoteBrowserStreamAck: (sessionId, seq) => state.acks.push([sessionId, seq]),
    onRemoteBrowserFrame: (listener) => {
      state.listener = listener;
      return () => {
        state.listener = null;
      };
    },
    remoteBrowserControl: async (sessionId, input) => {
      state.controls.push({ sessionId, input });
      // The host answers a close with the tabs it has left.
      if (input.type === 'close-tab') return state.closeReply?.(input);
    },
    openExternal: async () => {},
  };
  return state;
}

async function mount(props = { sessionId: 's', active: true }) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(RemoteBrowserPane, props)));
  const pane = {
    root,
    rerender: (next) => act(async () => root.render(React.createElement(RemoteBrowserPane, next))),
    unmount: async () => {
      if (!mounted.delete(pane)) return;
      await act(async () => root.unmount());
      host.remove();
    },
  };
  mounted.add(pane);
  return pane;
}

/** 200x100 box for a 100x50 picture of a 200x100 viewport: client px == page px. */
async function showFrame(state) {
  await act(async () => state.listener(streamFrame()));
  await flush();
  const image = document.querySelector('.browser-remote-content img');
  image.getBoundingClientRect = () => ({
    left: 0,
    top: 0,
    right: 200,
    bottom: 100,
    width: 200,
    height: 100,
    x: 0,
    y: 0,
    toJSON() {},
  });
  const content = document.querySelector('.browser-remote-content');
  content.setPointerCapture = () => {};
  return content;
}

const pointerEvent = (type, init) => {
  const event = new window.MouseEvent(type, { bubbles: true, cancelable: true, ...init });
  Object.defineProperty(event, 'pointerId', { value: init.pointerId ?? 1 });
  Object.defineProperty(event, 'pointerType', { value: init.pointerType ?? 'mouse' });
  return event;
};
const pointers = (state) => state.controls.map(({ input }) => input).filter((input) => input.type === 'pointer');
const wheelsSent = (state) => state.controls.map(({ input }) => input).filter((input) => input.type === 'wheel');
const pointerPhases = (state) => pointers(state).map((input) => [input.phase, input.button, input.x]);
const touchOn = (content) => (type, id, x, y) =>
  content.dispatchEvent(pointerEvent(type, { pointerType: 'touch', pointerId: id, clientX: x, clientY: y }));
const touchList = (content, type, points) => {
  const list = new window.TouchEvent(type, { bubbles: true, cancelable: true });
  Object.defineProperty(list, 'touches', {
    value: points.map(([clientX, clientY]) => ({ clientX, clientY, target: content })),
  });
  content.dispatchEvent(list);
};

function phoneUserAgent() {
  const agent = Object.getOwnPropertyDescriptor(window.navigator, 'userAgent');
  Object.defineProperty(window.navigator, 'userAgent', {
    configurable: true,
    value: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15',
  });
  return () => {
    if (agent) Object.defineProperty(window.navigator, 'userAgent', agent);
    else delete window.navigator.userAgent;
  };
}

async function withPane(body, { phone = false } = {}) {
  const screen = phone ? surface() : null;
  const state = fakeApi();
  const pane = await mount();
  try {
    await body({ state, pane, screen });
  } finally {
    await pane.unmount();
    screen?.restore();
  }
}

async function typingBar(state) {
  await showFrame(state);
  const textarea = document.querySelector('.browser-remote-keyboard textarea');
  const send = document.querySelector('.browser-remote-keyboard button.send-button');
  const props = textarea[Object.keys(textarea).find((name) => name.startsWith('__reactProps$'))];
  const fire = (event) => act(async () => textarea.dispatchEvent(event));
  await act(async () => textarea.focus());
  await flush();
  state.controls.length = 0;
  return {
    textarea,
    send,
    props,
    fire,
    keydown: (init) => fire(new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init })),
    input: () => fire(new window.Event('input', { bubbles: true })),
    sent: () => state.controls.map(({ input }) => input),
  };
}

async function submitAddress(text) {
  const address = document.querySelector('input[aria-label="Address bar"]');
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(address, text);
    address.dispatchEvent(new window.Event('input', { bubbles: true }));
    // React's input polyfill reads value changes off propertychange when no native input event arrives.
    address.propertyChange({ propertyName: 'value', target: address });
  });
  await act(async () => address.form.dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true })));
  await flush();
}

async function openNewTab(text) {
  await act(async () => document.querySelector('button[aria-label="New tab"]').click());
  await submitAddress(text);
}

const tabIds = () => [...document.querySelectorAll('[role="tab"]')].map((tab) => tab.getAttribute('data-page-id'));
const selectedTabId = () =>
  [...document.querySelectorAll('[role="tab"]')]
    .find((tab) => tab.getAttribute('aria-selected') === 'true')
    ?.getAttribute('data-page-id');

test('stream starts on activation and acks displayed frames, keeping the image across a metadata-only frame', async () => {
  await withPane(async ({ state }) => {
    assert.equal(state.streams.length, 1);
    assert.equal(state.streams[0][0], 's');
    assert.ok(state.streams[0][1].maxWidth > 0 && state.streams[0][1].maxHeight > 0);

    await act(async () => state.listener(streamFrame({ sessionId: 'other', seq: 9 })));
    await flush();
    assert.equal(document.querySelector('.browser-remote-content img'), null);
    assert.deepEqual(state.acks, []);

    await act(async () => state.listener(streamFrame({ seq: 1 })));
    await flush();
    const src = document.querySelector('.browser-remote-content img').getAttribute('src');
    assert.match(src, /^data:image\/jpeg;base64,AA==/);
    assert.deepEqual(state.acks, [['s', 1]]);

    await act(async () => state.listener(streamFrame({ seq: 2, image: undefined, title: 'Next' })));
    await flush();
    assert.equal(document.querySelector('.browser-remote-content img').getAttribute('src'), src);
    assert.deepEqual(state.acks.at(-1), ['s', 2]);
  });
});

test('an address sent with Enter or Go takes the focus off its field, which keeps the new address', async () => {
  await withPane(async ({ state }) => {
    await showFrame(state);
    const address = document.querySelector('input[aria-label="Address bar"]');
    assert.equal(address.value, 'https://example.test/');
    await act(async () => address.focus());
    assert.equal(document.activeElement, address);
    await submitAddress('https://next.test/');
    assert.notEqual(document.activeElement, address);
    assert.equal(address.value, 'https://next.test/');
    assert.deepEqual(state.controls.at(-1).input, { type: 'navigate', url: 'https://next.test/' });
  });
});

test('stream renews on its interval', async () => {
  await withPane(async ({ state }) => {
    await act(async () => state.renew());
    assert.equal(state.streams.length, 2);
    assert.ok(state.streams[1][1]);
  });
});

test('stream stops while the page is hidden and resumes when visible', async () => {
  await withPane(async ({ state }) => {
    const hidden = (value) => {
      Object.defineProperty(document, 'visibilityState', { value, configurable: true });
      document.dispatchEvent(new window.Event('visibilitychange'));
    };
    try {
      await act(async () => hidden('hidden'));
      assert.deepEqual(state.streams.at(-1), ['s', null]);
      await act(async () => hidden('visible'));
      assert.ok(state.streams.at(-1)[1]);
    } finally {
      Object.defineProperty(document, 'visibilityState', { value: 'visible', configurable: true });
    }
  });
});

test('stream stops when the pane is inactive or unmounted and restarts on activation', async () => {
  await withPane(async ({ state, pane }) => {
    await pane.rerender({ sessionId: 's', active: false });
    assert.deepEqual(state.streams.at(-1), ['s', null]);
    const count = state.streams.length;
    await pane.rerender({ sessionId: 's', active: true });
    assert.equal(state.streams.length, count + 1);
    await pane.unmount();
    assert.deepEqual(state.streams.at(-1), ['s', null]);
  });
});

test('mouse maps to hover and press/release for the shown document', async () => {
  await withPane(async ({ state }) => {
    const content = await showFrame(state);
    await act(async () => {
      content.dispatchEvent(pointerEvent('pointermove', { clientX: 50, clientY: 25, buttons: 0 }));
      content.dispatchEvent(pointerEvent('pointerdown', { clientX: 50, clientY: 25, button: 0, buttons: 1 }));
      content.dispatchEvent(pointerEvent('pointerup', { clientX: 50, clientY: 25, button: 0, buttons: 0 }));
    });
    await flush();
    const mouse = pointers(state);
    assert.deepEqual(
      mouse.map((input) => [input.phase, input.button]),
      [
        ['mouseMoved', 'none'],
        ['mousePressed', 'left'],
        ['mouseReleased', 'left'],
      ]
    );
    assert.equal(mouse[1].x, 50);
    assert.equal(mouse[1].y, 25);
    assert.ok(state.controls.every(({ input }) => input.documentId === 'd1'));
  });
});

test('the mouse wheel maps to page wheel input', async () => {
  await withPane(async ({ state }) => {
    const content = await showFrame(state);
    const wheel = new window.WheelEvent('wheel', {
      ...{ bubbles: true, cancelable: true, clientX: 50, clientY: 25, deltaY: 40 },
    });
    await act(async () => {
      content.dispatchEvent(wheel);
    });
    await flush();
    assert.equal(wheel.defaultPrevented, true, 'the page scrolls, the app does not');
    assert.equal(state.controls.at(-1).input.type, 'wheel');
    assert.equal(state.controls.at(-1).input.deltaY, 40);
  });
});

test('typing in the keyboard field and Backspace reach the page as text and key input', async () => {
  await withPane(async ({ state }) => {
    await showFrame(state);
    const textarea = document.querySelector('.browser-remote-keyboard textarea');
    textarea.value = 'A';
    await act(async () => textarea.dispatchEvent(new window.Event('input', { bubbles: true })));
    await flush();
    assert.deepEqual(state.controls.at(-1).input, { type: 'text', text: 'A', documentId: 'd1' });
    await act(async () => {
      textarea.dispatchEvent(
        new window.KeyboardEvent('keydown', { key: 'Backspace', bubbles: true, cancelable: true })
      );
    });
    await flush();
    assert.deepEqual(state.controls.at(-1).input, { type: 'key', key: 'Backspace', documentId: 'd1' });
  });
});

test('touch tap is a left click with an immediate local dot that lasts its indicator time', async () => {
  await withPane(async ({ state }) => {
    const touch = touchOn(await showFrame(state));
    const downAt = clock.now;
    await act(async () => {
      touch('pointerdown', 1, 50, 25);
    });
    assert.ok(document.querySelector('.browser-remote-touch-dot'));
    await act(async () => touch('pointerup', 1, 50, 25));
    await flush();
    assert.deepEqual(
      pointers(state).map((input) => [input.phase, input.button]),
      [
        ['mouseMoved', 'none'],
        ['mousePressed', 'left'],
        ['mouseReleased', 'left'],
      ]
    );
    await act(async () => wait(downAt + TOUCH_INDICATOR_MS - 1 - clock.now));
    assert.ok(document.querySelector('.browser-remote-touch-dot'));
    await act(async () => wait(1));
    assert.equal(document.querySelector('.browser-remote-touch-dot'), null);
  });
});

test('touch long-press without movement is a right click once held for the long-press time', async () => {
  await withPane(async ({ state }) => {
    const touch = touchOn(await showFrame(state));
    await act(async () => touch('pointerdown', 2, 60, 30));
    await act(async () => wait(TOUCH_LONG_PRESS_MS - 1));
    assert.equal(pointers(state).length, 0, 'not yet a long-press');
    await act(async () => wait(1));
    await act(async () => touch('pointerup', 2, 60, 30));
    await flush();
    assert.deepEqual(
      pointers(state).map((input) => [input.phase, input.button]),
      [
        ['mouseMoved', 'none'],
        ['mousePressed', 'right'],
        ['mouseReleased', 'right'],
      ]
    );
  });
});

test('touch one-finger drag presses at the start, streams left-button moves and releases last', async () => {
  await withPane(async ({ state }) => {
    const touch = touchOn(await showFrame(state));
    await act(async () => touch('pointerdown', 3, 10, 40));
    await act(async () => touch('pointermove', 3, 40, 40));
    await act(async () => wait(10));
    await act(async () => touch('pointermove', 3, 90, 40));
    await act(async () => touch('pointerup', 3, 90, 40));
    await flush();
    const drag = pointers(state);
    const phases = drag.map((input) => input.phase);
    assert.deepEqual(phases.slice(0, 2), ['mouseMoved', 'mousePressed']);
    assert.equal(phases.at(-1), 'mouseReleased');
    assert.equal(phases.indexOf('mouseReleased'), phases.length - 1);
    assert.equal(drag[1].x, 10);
    assert.equal(drag.at(-1).x, 90);
    assert.ok(
      drag.slice(2, -1).every((input) => input.phase === 'mouseMoved' && input.button === 'left' && input.buttons === 1)
    );
  });
});

test('touch two-finger pan with touch lists scrolls once per motion instead of clicking', async () => {
  await withPane(async ({ state }) => {
    const content = await showFrame(state);
    const touch = touchOn(content);
    await act(async () => {
      touch('pointerdown', 4, 50, 50);
      touchList(content, 'touchstart', [[50, 50]]);
      touch('pointerdown', 5, 150, 50);
      touchList(content, 'touchstart', [
        [50, 50],
        [150, 50],
      ]);
      touch('pointermove', 4, 50, 30);
      touch('pointermove', 5, 150, 30);
      touchList(content, 'touchmove', [
        [50, 30],
        [150, 30],
      ]);
      touch('pointerup', 4, 50, 30);
      touch('pointerup', 5, 150, 30);
    });
    await flush();
    assert.equal(pointers(state).length, 0);
    assert.ok(wheelsSent(state).length > 0);
    assert.equal(
      wheelsSent(state).reduce((sum, wheel) => sum + wheel.deltaY, 0),
      20,
      'not dispatched twice'
    );
  });
});

test('touch two-finger pan from pointer reports alone still scrolls and never zooms', async () => {
  await withPane(async ({ state }) => {
    const touch = touchOn(await showFrame(state));
    await act(async () => {
      touch('pointerdown', 6, 50, 50);
      touch('pointerdown', 7, 150, 50);
      for (let step = 1; step <= 3; step += 1) {
        touch('pointermove', 6, 50, 50 - step * 10);
        touch('pointermove', 7, 150, 50 - step * 10);
      }
      touch('pointerup', 6, 50, 20);
      touch('pointerup', 7, 150, 20);
    });
    await flush();
    assert.equal(pointers(state).length, 0);
    assert.equal(
      wheelsSent(state).reduce((sum, wheel) => sum + wheel.deltaY, 0),
      30
    );
    assert.equal(document.querySelector('.browser-remote-content img').style.transform, '', 'no local zoom');
  });
});

function surface({ phone = true } = {}) {
  const restoreAgent = phone ? phoneUserAgent() : null;
  const stage = { width: 390, height: 700 };
  const proto = window.HTMLElement.prototype;
  for (const [name, key] of [
    ['clientWidth', 'width'],
    ['clientHeight', 'height'],
  ]) {
    Object.defineProperty(proto, name, {
      configurable: true,
      get() {
        return this.classList?.contains('browser-remote-content') ? stage[key] : 0;
      },
    });
  }
  const visual = new window.EventTarget();
  visual.width = 390;
  visual.height = 800;
  Object.defineProperty(window, 'visualViewport', { configurable: true, value: visual });
  // The VirtualKeyboard API (Chromium): its rectangle over the page.
  const keyboard = new window.EventTarget();
  keyboard.boundingRect = { top: 0, bottom: 0, left: 0, right: 0, width: 0, height: 0 };
  Object.defineProperty(window.navigator, 'virtualKeyboard', { configurable: true, value: keyboard });
  return {
    stage,
    visual,
    keyboard,
    resize: () => act(async () => visual.dispatchEvent(new window.Event('resize'))),
    restore() {
      delete proto.clientWidth;
      delete proto.clientHeight;
      delete window.visualViewport;
      delete window.navigator.virtualKeyboard;
      restoreAgent?.();
    },
  };
}

const pictureOf = () => document.querySelector('.browser-remote-content img');

test('desktop pane: the picture stays contained in its box, as before', async () => {
  const screen = surface({ phone: false });
  const state = fakeApi();
  const pane = await mount();
  try {
    await showFrame(state);
    await act(async () => window.dispatchEvent(new window.Event('resize')));
    await flush();
    assert.equal(pictureOf().style.transform, '', 'no view transform');
    assert.equal(pictureOf().style.width, '', 'the CSS fit (100%, object-fit: contain)');
    assert.equal(
      document.querySelector('.browser-remote-keyboard').dataset.open,
      'false',
      'the typing bar is a toggle'
    );
  } finally {
    await pane.unmount();
    screen.restore();
  }
});

test('phone: the view fills one axis and the docked composer bar sends Enter', async () => {
  await withPane(
    async ({ state }) => {
      await showFrame(state);
      assert.equal(pictureOf().style.width, '200px');
      assert.match(pictureOf().style.transform, /translate\(0px, 0px\) scale\(7\)/);
      const bar = document.querySelector('.browser-remote-keyboard');
      assert.equal(bar.dataset.open, 'true', 'always shown');
      assert.equal(bar, document.querySelector('.browser-remote-pane').lastElementChild, 'docked under the page');
      assert.ok(bar.classList.contains('is-composer'));
      assert.equal(bar.querySelectorAll('button').length, 1);
      assert.equal(bar.querySelector('svg.lucide-x'), null, 'no X button');
      await act(async () => bar.querySelector('button.send-button').click());
      await flush();
      assert.deepEqual(
        state.controls.at(-1).input,
        { type: 'key', key: 'Enter', documentId: 'd1' },
        'send presses Enter'
      );
    },
    { phone: true }
  );
});

test('phone: the soft keyboard insets the view without a refit, and the view refits once it has slid away', async () => {
  await withPane(
    async ({ state, screen }) => {
      await showFrame(state);
      const textarea = document.querySelector('.browser-remote-keyboard textarea');
      await act(async () => textarea.focus());
      screen.visual.height = 450;
      screen.stage.height = 380;
      await screen.resize();
      assert.match(pictureOf().style.transform, /scale\(7\)/, 'no refit for the keyboard');
      await act(async () => textarea.blur());
      assert.match(pictureOf().style.transform, /scale\(7\)/, 'not at the blur');
      screen.visual.height = 600;
      await screen.resize();
      assert.match(pictureOf().style.transform, /scale\(7\)/, 'not while it slides away');
      screen.visual.height = 800;
      await screen.resize();
      assert.match(pictureOf().style.transform, /scale\(3\.8\)/, 'refit: 380 / 100');
    },
    { phone: true }
  );
});

test('phone: a split-screen resize with nothing focused refits, never an inset', async () => {
  await withPane(
    async ({ state, screen }) => {
      await showFrame(state);
      screen.visual.height = 600;
      screen.stage.height = 500;
      await screen.resize();
      assert.match(pictureOf().style.transform, /scale\(5\)/);
    },
    { phone: true }
  );
});

test('phone: typing, a composing Korean syllable included, stays in the bar; send delivers it whole, once, then Enter', async () => {
  const screen = surface();
  const state = fakeApi();
  const pane = await mount();
  try {
    await showFrame(state);
    const textarea = document.querySelector('.browser-remote-keyboard textarea');
    const send = document.querySelector('.browser-remote-keyboard button.send-button');
    // The DOM test env does not route composition events through React: call the field's handlers.
    const props = textarea[Object.keys(textarea).find((name) => name.startsWith('__reactProps$'))];
    const fire = (handler, data) => act(async () => props[handler]({ data, currentTarget: textarea, nativeEvent: {} }));
    const type = async (characters) => {
      textarea.value += characters;
      await act(async () => textarea.dispatchEvent(new window.Event('input', { bubbles: true })));
    };
    await act(async () => textarea.focus());
    await flush();
    const before = state.controls.length;
    await type('hi ');
    await fire('onCompositionStart', '');
    await fire('onCompositionUpdate', 'ㅎ');
    await type('하');
    await fire('onCompositionUpdate', '하');
    await flush();
    assert.equal(state.controls.length, before, 'nothing goes to the page while typing');
    assert.match(textarea.value, /hi 하$/, 'the composition shows in the bar');

    await act(async () => send.click());
    await flush();
    const sent = state.controls.slice(before).map(({ input }) => input);
    assert.deepEqual(
      sent,
      [
        { type: 'text', text: 'hi 하', documentId: 'd1' },
        { type: 'key', key: 'Enter', documentId: 'd1' },
      ],
      'the whole text once, and its Enter in the same send'
    );
    assert.equal(document.activeElement, textarea, 'focus is kept');
    assert.equal(textarea.value.replaceAll('\u200b', ''), '', 'the bar is cleared');
    // The IME's late end of the same composition sends nothing more.
    await fire('onCompositionEnd', '하');
    await flush();
    assert.equal(state.controls.length, before + 2);
  } finally {
    await pane.unmount();
    screen.restore();
  }
});

test('phone: a Gboard line break after a composition sends the text once', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      await act(async () => bar.props.onCompositionStart({ data: '', currentTarget: bar.textarea, nativeEvent: {} }));
      await bar.keydown({ key: 'Process', keyCode: 229 });
      bar.textarea.value += '한';
      await act(async () => bar.props.onCompositionEnd({ data: '한', currentTarget: bar.textarea, nativeEvent: {} }));
      const lineBreak = new window.Event('beforeinput', { bubbles: true, cancelable: true });
      lineBreak.inputType = 'insertLineBreak';
      await bar.fire(lineBreak);
      await flush();
      assert.equal(lineBreak.defaultPrevented, true);
      assert.deepEqual(bar.sent(), [
        { type: 'text', text: '한', documentId: 'd1' },
        { type: 'key', key: 'Enter', documentId: 'd1' },
      ]);
    },
    { phone: true }
  );
});

test('phone: a Samsung newline in the input event sends the text once', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      bar.textarea.value += 'ls\n';
      await bar.input();
      await flush();
      assert.deepEqual(bar.sent(), [
        { type: 'text', text: 'ls', documentId: 'd1' },
        { type: 'key', key: 'Enter', documentId: 'd1' },
      ]);
    },
    { phone: true }
  );
});

test('phone: special keys and chords go to the page at once while the bar is empty', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      await bar.keydown({ key: 'Escape', code: 'Escape' });
      await bar.keydown({ key: 'Tab', code: 'Tab' });
      await bar.keydown({ key: 'ArrowLeft', code: 'ArrowLeft' });
      await bar.keydown({ key: 'c', code: 'KeyC', ctrlKey: true });
      await flush();
      assert.deepEqual(
        bar.sent().map((input) => [input.type, input.key]),
        [
          ['key', 'Escape'],
          ['key', 'Tab'],
          ['key', 'ArrowLeft'],
          ['key', 'Control+c'],
        ]
      );
    },
    { phone: true }
  );
});

test('phone: with text buffered the arrows edit it, a chord still goes, and paste stays in the bar', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      bar.textarea.value += 'abc';
      await bar.input();
      await bar.keydown({ key: 'ArrowLeft', code: 'ArrowLeft' });
      assert.deepEqual(bar.sent(), []);
      await bar.keydown({ key: 'Escape', code: 'Escape' });
      const paste = new window.KeyboardEvent('keydown', {
        key: 'v',
        code: 'KeyV',
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      });
      await bar.fire(paste);
      await flush();
      assert.equal(paste.defaultPrevented, false);
      assert.deepEqual(
        bar.sent().map((input) => input.key),
        ['Escape']
      );
    },
    { phone: true }
  );
});

test('phone: a multi-line paste stays text in the bar until send', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      await bar.fire(new window.Event('paste', { bubbles: true }));
      bar.textarea.value += 'x\ny\n';
      await bar.input();
      await flush();
      assert.deepEqual(bar.sent(), []);
      assert.match(bar.textarea.value, /x\ny\n$/);
    },
    { phone: true }
  );
});

test('phone: the soft keyboard’s one Enter sends the bar’s text and presses Enter; Backspace edits a bar that has text', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      bar.textarea.value += 'ls -la';
      await bar.input();
      await bar.keydown({ key: 'Backspace' });
      await flush();
      assert.deepEqual(bar.sent(), [], 'Backspace edits a bar that has text');
      await bar.keydown({ key: 'Enter' });
      await flush();
      assert.deepEqual(bar.sent(), [
        { type: 'text', text: 'ls -la', documentId: 'd1' },
        { type: 'key', key: 'Enter', documentId: 'd1' },
      ]);
    },
    { phone: true }
  );
});

test('phone: an empty bar sends Enter, send and Backspace as keys for the page, once each', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      await bar.keydown({ key: 'Enter' });
      await act(async () => bar.send.click());
      await bar.keydown({ key: 'Backspace' });
      await flush();
      assert.deepEqual(
        bar.sent().map((input) => [input.type, input.key]),
        [
          ['key', 'Enter'],
          ['key', 'Enter'],
          ['key', 'Backspace'],
        ]
      );
    },
    { phone: true }
  );
});

test('phone: pasting goes into the bar like typing, and nothing is sent until send', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      const paste = new window.Event('paste', { bubbles: true, cancelable: true });
      Object.defineProperty(paste, 'clipboardData', { value: { getData: () => 'pasted' } });
      await bar.fire(paste);
      await flush();
      assert.equal(paste.defaultPrevented, false);
      assert.deepEqual(bar.sent(), []);
    },
    { phone: true }
  );
});

const bare = (field) => field.value.replaceAll('\u200b', '');
const typingLine = () => {
  const [plain, secret] = ['textarea', 'input'].map((name) =>
    document.querySelector(`.browser-remote-keyboard ${name}`)
  );
  return secret && !secret.hidden ? secret : plain;
};
/** What each line of the keyboard bar holds, the hidden one too. */
const lineTexts = () => [...document.querySelectorAll('.browser-remote-keyboard :is(textarea, input)')].map(bare);
const notice = () => document.querySelector('.browser-remote-status')?.textContent ?? '';
let fieldSeq = 100;
/** The PC tells which field of the page has the focus. */
const focusField = async (state, focusedField, overrides = {}) => {
  fieldSeq += 1;
  await act(async () => state.listener(streamFrame({ seq: fieldSeq, image: undefined, focusedField, ...overrides })));
  await flush();
};
const typeInLine = async (text) => {
  const line = typingLine();
  line.value += text;
  await act(async () => line.dispatchEvent(new window.Event('input', { bubbles: true })));
  await flush();
};

test('phone: for a page field that takes a secret the line is a password input, with no suggestions, that keeps the focus', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      await typeInLine('early');
      const left = [];
      bar.textarea.addEventListener('blur', () => left.push(bar.textarea.hidden));
      await focusField(state, { id: '1', secret: true });
      const line = typingLine();
      assert.equal(line.type, 'password');
      assert.equal(document.activeElement, line);
      assert.deepEqual(left, [false], 'a line hidden before the focus moved would drop it, and the keyboard');
      assert.equal(bar.textarea.hidden, true);
      assert.equal(line.value, 'early', 'what was typed before the PC told is masked too');
      assert.deepEqual(
        ['autocomplete', 'autocorrect', 'autocapitalize', 'spellcheck'].map((name) => line.getAttribute(name)),
        ['off', 'off', 'none', 'false']
      );

      line.value = '';
      await typeInLine('');
      state.controls.length = 0;
      await typeInLine('p w1');
      assert.equal(line.value, 'p w1', 'one dot for each character typed');
      assert.deepEqual(bar.sent(), []);
      await act(async () => bar.send.click());
      await flush();
      assert.deepEqual(bar.sent(), [
        { type: 'text', text: 'p w1', documentId: 'd1', secretField: '1' },
        { type: 'key', key: 'Enter', documentId: 'd1', secretField: '1' },
      ]);
      assert.equal(bare(line), '');
      assert.equal(document.activeElement, line);
      line.value = '';
      await typeInLine('');
      assert.deepEqual(bar.sent().at(-1), { type: 'key', key: 'Backspace', documentId: 'd1' });
    },
    { phone: true }
  );
});

test('phone: the line follows a page that shows its password and hides it again', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      await focusField(state, { id: '1', secret: true });
      await typeInLine('hunter2');
      await focusField(state, { id: '1', secret: false });
      assert.equal(typingLine(), bar.textarea);
      assert.equal(bar.textarea.value, 'hunter2');
      assert.equal(document.activeElement, bar.textarea);
      assert.equal(document.querySelector('.browser-remote-keyboard input'), null);
      await focusField(state, { id: '1', secret: true });
      assert.equal(typingLine().type, 'password');
      assert.equal(typingLine().value, 'hunter2');
      assert.equal(bar.textarea.value, '');
      assert.deepEqual(bar.sent(), []);
    },
    { phone: true }
  );
});

test('phone: an unsent secret is forgotten with its field, its page, the view and the app in the background', async () => {
  const visibility = (value) => {
    Object.defineProperty(document, 'visibilityState', { value, configurable: true });
    document.dispatchEvent(new window.Event('visibilitychange'));
  };
  const secret = { id: '1', secret: true };
  for (const [name, leave] of [
    ['another secret field', ({ state }) => focusField(state, { id: '2', secret: true })],
    ['a plain field', ({ state }) => focusField(state, { id: '3', secret: false })],
    ['no field', ({ state }) => focusField(state, { id: '', secret: false })],
    ['another document', ({ state }) => focusField(state, undefined, { documentId: 'd2' })],
    ['the view closed', ({ pane }) => pane.rerender({ sessionId: 's', active: false })],
    ['the background', () => act(async () => visibility('hidden'))],
    ['the page leaving', () => act(async () => window.dispatchEvent(new window.Event('pagehide')))],
  ]) {
    await withPane(
      async (view) => {
        const bar = await typingBar(view.state);
        await focusField(view.state, secret);
        await typeInLine('hunter2');
        assert.equal(typingLine().value, 'hunter2');
        try {
          await leave(view);
          await flush();
          assert.equal(lineTexts().join(''), '', name);
          assert.deepEqual(bar.sent(), [], `${name}: nothing goes to the page`);
          if (name !== 'the view closed') assert.equal(notice(), 'Input was not sent.', name);
        } finally {
          visibility('visible');
        }
      },
      { phone: true }
    );
  }
});

test('phone: a plain draft outlives a focus change, and a PC that does not tell the field has the line as before', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      await typeInLine('draft');
      await focusField(state, undefined);
      assert.equal(document.querySelector('.browser-remote-keyboard input'), null);
      await focusField(state, { id: '1', secret: false });
      await focusField(state, { id: '2', secret: false });
      assert.equal(typingLine(), bar.textarea);
      assert.equal(bare(bar.textarea), 'draft');
    },
    { phone: true }
  );
});

test('a paired PC types a secret through a password input that holds nothing of it', async () => {
  await withPane(async ({ state }) => {
    const bar = await typingBar(state);
    await focusField(state, { id: '1', secret: true });
    const line = typingLine();
    assert.equal(line.type, 'password');
    assert.equal(document.activeElement, line);
    await typeInLine('x');
    assert.equal(line.value, '');
    assert.deepEqual(bar.sent(), [{ type: 'text', text: 'x', documentId: 'd1', secretField: '1' }]);
    await focusField(state, { id: '2', secret: false });
    assert.equal(document.activeElement, bar.textarea);
    await typeInLine('y');
    assert.deepEqual(bar.sent().at(-1), { type: 'text', text: 'y', documentId: 'd1' });
  });
});

test('a secret the PC refused, for its field lost the focus, is kept nowhere and the view says so', async () => {
  for (const phone of [true, false]) {
    await withPane(
      async ({ state }) => {
        const bar = await typingBar(state);
        await focusField(state, { id: '1', secret: true });
        window.mixdogDesktop.remoteBrowserControl = async (_sessionId, input) => {
          if (input.secretField !== undefined) throw new Error('The focus left the field; input was not sent.');
        };
        await typeInLine('hunter2');
        if (phone) await act(async () => bar.send.click());
        await flush();
        assert.equal(notice(), 'Input was not sent.');
        assert.deepEqual(lineTexts(), ['', '']);
      },
      { phone }
    );
  }
});

const UNKNOWN = { id: '', secret: true };
/** The document's first read of its focus has not answered. */
const PENDING = { ...UNKNOWN, pending: true };

test('phone: while the PC cannot tell the field the line is masked, and what was typed then is never shown', async () => {
  const plain = { id: '3', secret: false };
  for (const [name, next, overrides, kept] of [
    ['a plain field', plain, {}, 'draft'],
    ['no field', { id: '', secret: false }, {}, 'draft'],
    ['a secret field', { id: '1', secret: true }, {}, 'draft hunter2'],
    ['another document, not told yet', PENDING, { documentId: 'd2' }, 'draft'],
    ['a secret field of another document', { id: '4', secret: true }, { documentId: 'd2' }, 'draft'],
  ]) {
    await withPane(
      async ({ state }) => {
        const bar = await typingBar(state);
        await focusField(state, plain);
        await typeInLine('draft');
        await focusField(state, UNKNOWN);
        assert.equal(typingLine().type, 'password');
        assert.equal(document.activeElement, typingLine());
        assert.equal(bare(typingLine()), 'draft');
        await typeInLine(' hunter2');
        await focusField(state, next, overrides);
        assert.equal(bare(typingLine()), kept, name);
        assert.equal(typingLine().type === 'password', next.secret, name);
        assert.equal(document.activeElement, typingLine(), name);
        assert.deepEqual(bar.sent(), [], name);
        assert.equal(notice(), kept === 'draft hunter2' ? '' : 'Input was not sent.', name);
      },
      { phone: true }
    );
  }
});

test('phone: what is sent while the PC cannot tell the field says so, and is no draft afterwards', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      await typeInLine('draft');
      await focusField(state, UNKNOWN);
      await act(async () => bar.send.click());
      await flush();
      assert.deepEqual(bar.sent(), [
        { type: 'text', text: 'draft', documentId: 'd1', secretField: '' },
        { type: 'key', key: 'Enter', documentId: 'd1', secretField: '' },
      ]);
      await focusField(state, { id: '3', secret: false });
      assert.equal(bare(typingLine()), '');
    },
    { phone: true }
  );
});

test('phone: what is typed before a new page told its field is kept, whatever the field turns out to be', async () => {
  const plain = { id: '3', secret: false };
  for (const [name, answer, typedMasked] of [
    ['a plain field', plain, false],
    ['no field', { id: '', secret: false }, false],
    ['a secret field', { id: '4', secret: true }, true],
    ['one that cannot be read', UNKNOWN, true],
  ]) {
    await withPane(
      async ({ state }) => {
        const bar = await typingBar(state);
        await focusField(state, plain);
        await typeInLine('dra');
        await focusField(state, PENDING, { documentId: 'd2' });
        const line = typingLine();
        assert.equal(line.type, 'password', 'no keyboard learns it');
        assert.equal(document.activeElement, line);
        await typeInLine('ft x');
        await focusField(state, answer, { documentId: 'd2' });
        assert.equal(bare(typingLine()), 'draft x', name);
        assert.equal(typingLine().type === 'password', typedMasked, name);
        assert.equal(document.activeElement, typingLine(), name);
        await typeInLine('y');
        assert.equal(bare(typingLine()), 'draft xy', `${name}: still editable`);
        assert.deepEqual(bar.sent(), [], name);
        assert.equal(notice(), '', name);
      },
      { phone: true }
    );
  }
});

test('phone: what was typed for a page that never told its field does not pass to the next one', async () => {
  for (const [name, answer] of [
    ['plain', { id: '3', secret: false }],
    ['secret', { id: '4', secret: true }],
    ['not told either', PENDING],
  ]) {
    for (const draft of ['', 'draft']) {
      await withPane(
        async ({ state }) => {
          const bar = await typingBar(state);
          if (draft) await typeInLine(draft);
          await focusField(state, PENDING);
          await typeInLine('hunter2');
          assert.equal(notice(), '');
          await focusField(state, answer, { documentId: 'd2' });
          assert.equal(lineTexts().join(''), draft, name);
          assert.equal(typingLine().type === 'password', answer.secret, name);
          assert.equal(notice(), 'Input was not sent.', name);
          assert.deepEqual(bar.sent(), [], name);
        },
        { phone: true }
      );
    }
  }
});

test('phone: Send before a new page told its field waits for it; with the page gone the view says so', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      const send = async (text) => {
        await typeInLine(text);
        await act(async () => bar.send.click());
        await flush();
      };
      await focusField(state, PENDING, { documentId: 'd2' });
      await send('hunter2');
      assert.deepEqual(bar.sent(), []);
      await focusField(state, { id: '4', secret: true }, { documentId: 'd2' });
      const tag = { documentId: 'd2', secretField: '4' };
      assert.deepEqual(bar.sent(), [
        { type: 'text', text: 'hunter2', ...tag },
        { type: 'key', key: 'Enter', ...tag },
      ]);
      state.controls.length = 0;

      await focusField(state, PENDING, { documentId: 'd3' });
      await send('hello');
      await focusField(state, { id: '5', secret: false }, { documentId: 'd4' });
      assert.deepEqual(bar.sent(), []);
      assert.equal(notice(), 'Input was not sent.');
    },
    { phone: true }
  );
});

test('a paired PC types into a new page in order once it told its field, clicks included', async () => {
  await withPane(async ({ state }) => {
    const bar = await typingBar(state);
    await focusField(state, PENDING, { documentId: 'd2' });
    const content = document.querySelector('.browser-remote-content');
    await typeInLine('a');
    await act(async () =>
      typingLine().dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Tab', bubbles: true }))
    );
    await typeInLine('b');
    for (const type of ['pointermove', 'pointerdown', 'pointerup']) {
      await act(async () => content.dispatchEvent(pointerEvent(type, { clientX: 20, clientY: 20, button: 0 })));
    }
    await flush();
    assert.deepEqual(bar.sent(), []);
    await focusField(state, { id: '3', secret: false }, { documentId: 'd2' });
    assert.deepEqual(
      bar.sent().map((input) => [input.text ?? input.key ?? input.phase, input.documentId, input.secretField]),
      ['a', 'Tab', 'b', 'mousePressed', 'mouseReleased'].map((what) => [what, 'd2', undefined])
    );
    await typeInLine('c');
    assert.equal(bar.sent().at(-1).text, 'c', 'then as it is typed');
  });
});

test('text a page left behind did not take is told; a click it did not take is not', async () => {
  await withPane(async ({ state }) => {
    await typingBar(state);
    window.mixdogDesktop.remoteBrowserControl = async () => {
      throw new Error('Remote Browser Use page changed; input was not sent.');
    };
    const content = document.querySelector('.browser-remote-content');
    await act(async () => content.dispatchEvent(pointerEvent('pointerdown', { clientX: 20, clientY: 20, button: 0 })));
    await flush();
    assert.equal(notice(), '');
    await typeInLine('a');
    await flush();
    assert.equal(notice(), 'Input was not sent.');
  });
});

/** A composition of `textarea`, whose late end the IME tells once the focus has left. */
const compose = (bar, handler, data) =>
  act(async () => bar.props[handler]({ data, currentTarget: bar.textarea, nativeEvent: {} }));

test('phone: a composition the line changes under is in the text once, and emptying the new line is no Backspace', async () => {
  await withPane(
    async ({ state }) => {
      const bar = await typingBar(state);
      await typeInLine('hi ');
      await compose(bar, 'onCompositionStart', '');
      bar.textarea.value += '하';
      await focusField(state, { id: '1', secret: true });
      const line = typingLine();
      assert.equal(line.value, 'hi 하');
      bar.textarea.value = '하';
      await compose(bar, 'onCompositionEnd', '하');
      await bar.input();
      assert.equal(bar.textarea.value, '');
      line.value = '';
      await typeInLine('');
      assert.deepEqual(bar.sent(), [], 'the text was deleted, not something on the page');
      await typeInLine('x');
      await act(async () => bar.send.click());
      await flush();
      assert.deepEqual(
        bar.sent().map((input) => input.text ?? input.key),
        ['x', 'Enter']
      );
    },
    { phone: true }
  );
});

test('a paired PC drops a composition the line changes under: the page committed its own', async () => {
  await withPane(async ({ state }) => {
    const bar = await typingBar(state);
    await compose(bar, 'onCompositionStart', '');
    await compose(bar, 'onCompositionUpdate', '하');
    await flush();
    assert.deepEqual(
      bar.sent().map((input) => input.type),
      ['composition']
    );
    await focusField(state, { id: '1', secret: true });
    bar.textarea.value = '하';
    await compose(bar, 'onCompositionEnd', '하');
    await bar.input();
    await flush();
    assert.equal(bar.sent().length, 1, 'nothing of it goes into the field that has the focus now');
    await typeInLine('x');
    assert.deepEqual(bar.sent().at(-1), { type: 'text', text: 'x', documentId: 'd1', secretField: '1' });
  });
});

test('phone: a keyboard the VirtualKeyboard API reports over the page insets the view without a resize', async () => {
  const screen = surface();
  const state = fakeApi();
  const pane = await mount();
  try {
    const content = await showFrame(state);
    content.getBoundingClientRect = () => ({
      left: 0,
      top: 0,
      right: 390,
      bottom: 700,
      width: 390,
      height: 700,
      x: 0,
      y: 0,
    });
    const touch = (type, id, x, y) =>
      content.dispatchEvent(pointerEvent(type, { pointerType: 'touch', pointerId: id, clientX: x, clientY: y }));
    const dragUp = async (id) => {
      await act(async () => touch('pointerdown', id, 100, 500));
      await act(async () => touch('pointermove', id, 100, 450));
      await act(async () => touch('pointermove', id, 100, 400));
      await act(async () => touch('pointerup', id, 100, 400));
    };
    // The page fills the stage's height: no vertical room.
    await dragUp(1);
    assert.match(pictureOf().style.transform, /translate\(0px, 0px\) scale\(7\)/);
    // The keyboard covers the stage's bottom 300 px; nothing was resized.
    screen.keyboard.boundingRect = { top: 400, bottom: 800, left: 0, right: 390, width: 390, height: 400 };
    await act(async () => screen.keyboard.dispatchEvent(new window.Event('geometrychange')));
    assert.match(pictureOf().style.transform, /translate\(0px, 0px\) scale\(7\)/, 'the view stays');
    await dragUp(2);
    assert.match(pictureOf().style.transform, /translate\(0px, -100px\) scale\(7\)/, 'brought up over it');
  } finally {
    await pane.unmount();
    screen.restore();
  }
});

const dot = () => document.querySelector('.browser-remote-touch-dot');

test('phone touch: a tap is a left click whose ring appears once it was sent', async () => {
  await withPane(
    async ({ state }) => {
      const touch = touchOn(await showFrame(state));
      await act(async () => touch('pointerdown', 1, 50, 25));
      assert.equal(dot(), null);
      await act(async () => touch('pointerup', 1, 50, 25));
      await flush();
      assert.deepEqual(pointerPhases(state), [
        ['mouseMoved', 'none', 50],
        ['mousePressed', 'left', 50],
        ['mouseReleased', 'left', 50],
      ]);
      assert.equal(dot().style.width, '50px');
    },
    { phone: true }
  );
});

test('phone touch: a long-press is a right click where the finger rests; moving on drags nothing', async () => {
  await withPane(
    async ({ state }) => {
      const touch = touchOn(await showFrame(state));
      await act(async () => touch('pointerdown', 2, 60, 30));
      await act(async () => wait(TOUCH_LONG_PRESS_MS));
      assert.equal(dot().style.width, '110px', 'a press’s ring');
      await act(async () => touch('pointermove', 2, 90, 40));
      await act(async () => touch('pointerup', 2, 90, 40));
      await flush();
      assert.deepEqual(pointerPhases(state), [
        ['mouseMoved', 'none', 60],
        ['mousePressed', 'right', 60],
        ['mouseReleased', 'right', 60],
      ]);
      assert.equal(wheelsSent(state).length, 0);
    },
    { phone: true }
  );
});

test('phone touch: on a view zoomed in past the whole page one finger moves the view, never the page', async () => {
  await withPane(
    async ({ state }) => {
      const touch = touchOn(await showFrame(state));
      await act(async () => touch('pointerdown', 3, 100, 300));
      await act(async () => touch('pointermove', 3, 80, 300));
      await act(async () => touch('pointermove', 3, 50, 300));
      await act(async () => touch('pointerup', 3, 50, 300));
      await flush();
      assert.equal(pointers(state).length, 0);
      assert.match(pictureOf().style.transform, /translate\(-50px, 0px\) scale\(7\)/);
    },
    { phone: true }
  );
});

test('phone touch: two fingers tapped are a right click where the first went down', async () => {
  await withPane(
    async ({ state }) => {
      const touch = touchOn(await showFrame(state));
      await act(async () => {
        touch('pointerdown', 4, 70, 30);
        touch('pointerdown', 5, 120, 30);
        touch('pointerup', 4, 70, 30);
        touch('pointerup', 5, 120, 30);
      });
      await flush();
      assert.deepEqual(pointerPhases(state), [
        ['mouseMoved', 'none', 70],
        ['mousePressed', 'right', 70],
        ['mouseReleased', 'right', 70],
      ]);
    },
    { phone: true }
  );
});

test('phone touch: a tap at the screen’s edge is delivered to the page', async () => {
  await withPane(
    async ({ state }) => {
      const touch = touchOn(await showFrame(state));
      await act(async () => {
        touch('pointerdown', 6, 5, 40);
        touch('pointerup', 6, 5, 40);
      });
      await flush();
      assert.deepEqual(pointerPhases(state), [
        ['mouseMoved', 'none', 5],
        ['mousePressed', 'left', 5],
        ['mouseReleased', 'left', 5],
      ]);
    },
    { phone: true }
  );
});

test('phone touch: a swipe inward from the screen’s edge is the system’s and reaches neither page nor view', async () => {
  await withPane(
    async ({ state }) => {
      const touch = touchOn(await showFrame(state));
      await act(async () => {
        touch('pointerdown', 7, 5, 40);
        touch('pointermove', 7, 30, 40);
        touch('pointermove', 7, 60, 40);
        touch('pointerup', 7, 60, 40);
      });
      await flush();
      assert.equal(pointers(state).length, 0);
      assert.match(pictureOf().style.transform, /translate\(0px, 0px\) scale\(7\)/, 'the view did not move');
    },
    { phone: true }
  );
});

/** A frame of a page fitted to the 390x700 phone stage: client px == page px. */
async function showFittedFrame(state, overrides = {}) {
  await act(async () =>
    state.listener(streamFrame({ width: 195, height: 350, viewportWidth: 390, viewportHeight: 700, ...overrides }))
  );
  await flush();
  const box = { left: 0, top: 0, right: 390, bottom: 700, width: 390, height: 700, x: 0, y: 0, toJSON() {} };
  pictureOf().getBoundingClientRect = () => box;
  const content = document.querySelector('.browser-remote-content');
  content.getBoundingClientRect = () => box;
  content.setPointerCapture = () => {};
  return content;
}

/** A finger drawn in 4 frame-paced steps; `rest` ms held still before lifting (no fling). */
const drawFinger = async (touch, id, from, to, rest = 0) => {
  await act(async () => touch('pointerdown', id, from.x, from.y));
  for (let step = 1; step <= 4; step += 1) {
    await act(async () => wait(FRAME_MS));
    const x = from.x + ((to.x - from.x) * step) / 4;
    const y = from.y + ((to.y - from.y) * step) / 4;
    await act(async () => touch('pointermove', id, x, y));
  }
  if (rest) await act(async () => wait(rest));
  await act(async () => touch('pointerup', id, to.x, to.y));
};

test('phone touch: on a page shown whole one finger scrolls the page, flinging on, and the view stays', async () => {
  await withPane(
    async ({ state }) => {
      const touch = touchOn(await showFittedFrame(state));
      assert.match(pictureOf().style.transform, /translate\(0px, 0px\) scale\(1\)/);
      await drawFinger(touch, 1, { x: 100, y: 500 }, { x: 100, y: 400 });
      await flush();
      const dragged = wheelsSent(state).reduce((sum, wheel) => sum + wheel.deltaY, 0);
      assert.ok(dragged >= 100, `the page scrolled with the finger (${dragged})`);
      await act(async () => wait(1_000));
      const wheels = wheelsSent(state);
      assert.ok(wheels.reduce((sum, wheel) => sum + wheel.deltaY, 0) > dragged, 'the scroll coasts on');
      assert.ok(wheels.every((wheel) => wheel.deltaY > 0 && wheel.deltaX === 0));
      assert.equal(pointers(state).length, 0, 'no click, no press');
      assert.match(pictureOf().style.transform, /translate\(0px, 0px\) scale\(1\)/, 'the view stayed');
    },
    { phone: true }
  );
});

test('phone touch: a double tap zooms the view in about it and back out, never a double-click; zoomed, one finger pans', async () => {
  await withPane(
    async ({ state }) => {
      const touch = touchOn(await showFittedFrame(state));
      const doubleTap = async (x, y) => {
        await act(async () => touch('pointerdown', 1, x, y));
        await act(async () => touch('pointerup', 1, x, y));
        await act(async () => wait(100));
        await act(async () => touch('pointerdown', 2, x + 20, y));
        await act(async () => touch('pointerup', 2, x + 20, y));
        await flush();
      };
      await doubleTap(100, 200);
      assert.match(pictureOf().style.transform, /translate\(-120px, -200px\) scale\(2\)/, 'zoomed in about the tap');
      assert.deepEqual(
        pointers(state).map((input) => [input.phase, input.button, input.clickCount]),
        [
          ['mouseMoved', 'none', 1],
          ['mousePressed', 'left', 1],
          ['mouseReleased', 'left', 1],
        ],
        'the first tap clicked once; the second only zoomed'
      );
      await act(async () => wait(1_000));
      state.controls.length = 0;
      await drawFinger(touch, 3, { x: 200, y: 300 }, { x: 250, y: 300 }, 200);
      await flush();
      assert.match(pictureOf().style.transform, /translate\(-70px, -200px\) scale\(2\)/, 'the zoomed view panned');
      assert.equal(wheelsSent(state).length, 0, 'the page did not scroll');
      await act(async () => wait(1_000));
      await doubleTap(200, 300);
      assert.match(pictureOf().style.transform, /translate\(0px, 0px\) scale\(1\)/, 'back out to the whole page');
    },
    { phone: true }
  );
});

test('phone touch: two quick taps on controls a finger apart are two clicks, not a zoom', async () => {
  await withPane(
    async ({ state }) => {
      const touch = touchOn(await showFittedFrame(state));
      await act(async () => touch('pointerdown', 1, 100, 200));
      await act(async () => touch('pointerup', 1, 100, 200));
      await act(async () => wait(100));
      await act(async () => touch('pointerdown', 2, 160, 200));
      await act(async () => touch('pointerup', 2, 160, 200));
      await flush();
      assert.deepEqual(
        pointers(state)
          .filter((input) => input.phase === 'mousePressed')
          .map((input) => [input.x, input.clickCount]),
        [
          [100, 1],
          [160, 1],
        ]
      );
      assert.match(pictureOf().style.transform, /translate\(0px, 0px\) scale\(1\)/, 'no zoom');
    },
    { phone: true }
  );
});

test('phone: a tap never raises the keyboard, a takeover’s or a focused field’s either; typing starts from the bar', async () => {
  await withPane(
    async ({ state }) => {
      const { holdBrowserTakeover } = await import('./browser-takeover-input.ts');
      const release = holdBrowserTakeover('s', '');
      try {
        const touch = touchOn(await showFrame(state));
        const textarea = document.querySelector('.browser-remote-keyboard textarea');
        await act(async () => state.listener(streamFrame({ seq: 2, fieldFocus: 0, image: undefined })));
        await act(async () => touch('pointerdown', 1, 50, 25));
        await act(async () => touch('pointerup', 1, 50, 25));
        await flush();
        await act(async () => state.listener(streamFrame({ seq: 3, fieldFocus: 1, image: undefined })));
        await flush();
        assert.equal(pointers(state).filter((input) => input.phase === 'mousePressed').length, 1, 'the tap clicked');
        assert.notEqual(document.activeElement, textarea, 'no focus outside the tap: iOS would open no keyboard');
        assert.equal(textarea.placeholder !== '', true, 'the bar under the page is where typing starts');
      } finally {
        release();
      }
    },
    { phone: true }
  );
});

test('phone: Back or a swipe on the sheet holding the page’s slot goes back while it can; a failed stream or another sheet closes', async () => {
  const screen = surface();
  const state = fakeApi();
  const proto = window.HTMLElement.prototype;
  const measure = proto.getBoundingClientRect;
  proto.getBoundingClientRect = function getBoundingClientRect() {
    return this.classList.contains('session-browser-slot')
      ? { left: 0, top: 0, right: 390, bottom: 700, width: 390, height: 700, x: 0, y: 0, toJSON() {} }
      : measure.call(this);
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  // As the app places it: the sheet holds only the slot; the page renders in
  // the parking host and is positioned over the slot.
  function Sheets() {
    const controller = useSessionBrowserSurfaces((props) =>
      React.createElement(RemoteBrowserPane, { sessionId: props.sessionId, active: props.active })
    );
    return React.createElement(
      React.Fragment,
      null,
      React.createElement(
        'div',
        { className: 'pane-side-dock', 'data-open': 'true' },
        React.createElement(SessionBrowserSlot, { controller, sessionId: 's', active: true, foreground: true })
      ),
      React.createElement('div', { className: 'pane-side-dock other-sheet' }),
      React.createElement(SessionBrowserParkingHost, { controller })
    );
  }
  try {
    await act(async () => root.render(React.createElement(Sheets)));
    await flush();
    const sheet = document.querySelector('.pane-side-dock[data-open="true"]');
    const other = document.querySelector('.other-sheet');
    const pane = document.querySelector('.browser-remote-pane');
    assert.ok(pane && !sheet.contains(pane), 'the page is not inside the sheet');
    await showFrame(state);
    const backs = () => state.controls.filter(({ input }) => input.type === 'back');
    assert.equal(sheetWentBack(sheet), false, 'no history: the sheet closes');
    await act(async () => state.listener(streamFrame({ seq: 2, canGoBack: true, image: undefined })));
    assert.equal(sheetWentBack(other), false, 'a sheet that does not hold the page');
    assert.equal(sheetWentBack(sheet), true, 'the sheet stays');
    await flush();
    assert.equal(backs().length, 1, 'the page went back');
    window.mixdogDesktop.remoteBrowserStream = async () => {
      throw new Error('stream gone');
    };
    await act(async () => state.renew());
    await flush();
    assert.equal(sheetWentBack(sheet), false, 'a failed stream no longer holds the sheet');
    assert.equal(backs().length, 1);
  } finally {
    await act(async () => root.unmount());
    await flush();
    host.remove();
    proto.getBoundingClientRect = measure;
    screen.restore();
  }
});

function withTakeover(body) {
  return withPane(async ({ state }) => {
    const { holdBrowserTakeover } = await import('./browser-takeover-input.ts');
    const content = await showFrame(state);
    await act(async () => state.listener(streamFrame({ seq: 2, documentId: 'p3:0', image: undefined })));
    await flush();
    const textarea = document.querySelector('.browser-remote-keyboard textarea');
    const touch = touchOn(content);
    let nextId = 0;
    const tap = async () => {
      nextId += 1;
      await act(async () => touch('pointerdown', nextId, 50, 25));
      await act(async () => touch('pointerup', nextId, 50, 25));
    };
    const releases = [];
    const hold = (session, tab) => {
      let release = holdBrowserTakeover(session, tab);
      const once = () => {
        release?.();
        release = null;
      };
      releases.push(once);
      return once;
    };
    try {
      await body({ state, textarea, tap, hold });
    } finally {
      for (const release of releases) release();
    }
  });
}

test('without this page’s takeover a tap only clicks and leaves the keyboard alone', async () => {
  await withTakeover(async ({ textarea, tap, hold }) => {
    await tap();
    assert.notEqual(document.activeElement, textarea);
    const other = hold('other', 'p3');
    await tap();
    assert.notEqual(document.activeElement, textarea);
    other();
    hold('s', 'p9');
    await tap();
    assert.notEqual(document.activeElement, textarea);
  });
});

test('during this page’s takeover a tap clicks the page, then raises the keyboard field, again on the next tap', async () => {
  await withTakeover(async ({ state, textarea, tap, hold }) => {
    hold('s', 'p3');
    const copy = hold('s', 'p3');
    copy();
    await flush();
    await tap();
    await flush();
    assert.deepEqual(
      pointers(state).map((input) => input.phase),
      ['mouseMoved', 'mousePressed', 'mouseReleased']
    );
    assert.equal(document.activeElement, textarea);
    let focused = 0;
    textarea.addEventListener('focus', () => focused++);
    state.controls.length = 0;
    await act(async () => wait(DOUBLE_TAP_TIMEOUT_MS - FRAME_MS));
    await tap();
    assert.equal(focused, 1);
    assert.equal(pointers(state).filter((input) => input.phase === 'mousePressed').length, 1);
  });
});

test('during a takeover what is typed, a password included, goes to the page and nowhere else', async () => {
  await withTakeover(async ({ state, textarea, hold }) => {
    hold('s', 'p3');
    await flush();
    textarea.value = 'hunter2';
    await act(async () => textarea.dispatchEvent(new window.Event('input', { bubbles: true })));
    await flush();
    assert.deepEqual(state.controls.at(-1), {
      sessionId: 's',
      input: { type: 'text', text: 'hunter2', documentId: 'p3:0' },
    });
    assert.equal(textarea.value, '');
  });
});

test('once the takeover is over taps leave the keyboard alone again', async () => {
  await withTakeover(async ({ textarea, tap, hold }) => {
    const release = hold('s', 'p3');
    await flush();
    release();
    await flush();
    await tap();
    assert.notEqual(document.activeElement, textarea);
  });
});

test('a takeover handoff that names no tab covers the page as streamed', async () => {
  await withTakeover(async ({ textarea, tap, hold }) => {
    hold('s', '');
    await tap();
    assert.equal(document.activeElement, textarea);
  });
});

test('touches on the frame are cancelled so the platform cannot claim them; controls over it keep theirs', async () => {
  const state = fakeApi();
  const pane = await mount();
  try {
    const content = await showFrame(state);
    // React registers touchstart/touchmove passive at its root, so only the
    // pane's own listener can stop iOS WebKit from taking the touch for a
    // scroll, zoom, selection or callout (pointercancel ends the gesture).
    const touch = (target, type) => {
      const event = new window.TouchEvent(type, { bubbles: true, cancelable: true });
      target.dispatchEvent(event);
      return event.defaultPrevented;
    };
    assert.equal(touch(content, 'touchstart'), true);
    assert.equal(touch(content, 'touchmove'), true);
    const zoomButton = content.querySelector('.browser-zoom-pill button');
    assert.ok(zoomButton);
    assert.equal(touch(zoomButton, 'touchstart'), false, 'the zoom pill keeps its tap');
  } finally {
    await pane.unmount();
  }
});

test('touch controller maps gestures with injected timing', async () => {
  const sent = [];
  const controller = createRemoteTouchController({
    page: (x, y) => ({ x, y }),
    pageDelta: (dx, dy) => ({ x: dx, y: dy }),
    send: (action) => sent.push(action),
    panning: () => false,
    pan() {},
    longPressMs: 15,
  });
  controller.down(1, 5, 5);
  await wait(40);
  controller.up(1, 5, 5);
  assert.deepEqual(
    sent.map((action) => `${action.phase}:${action.button}`),
    ['mouseMoved:none', 'mousePressed:right', 'mouseReleased:right']
  );
  sent.length = 0;
  controller.down(2, 5, 5);
  controller.move(2, 5, 6);
  controller.up(2, 5, 6);
  assert.deepEqual(
    sent.map((action) => action.phase),
    ['mouseMoved', 'mousePressed', 'mouseReleased'],
    'movement inside the slop is still a tap'
  );
  // A cancelled drag releases the held button.
  sent.length = 0;
  controller.down(3, 0, 0);
  controller.move(3, 30, 0);
  controller.cancel(3);
  assert.equal(sent.at(-1).phase, 'mouseReleased');
});

test('a document change applies metadata at once and drops input for the old document', async () => {
  const state = fakeApi();
  const pane = await mount();
  try {
    const content = await showFrame(state);
    await act(async () => {
      content.dispatchEvent(pointerEvent('pointerdown', { clientX: 50, clientY: 25, button: 0, buttons: 1 }));
    });
    await flush();
    state.controls.length = 0;
    await act(async () => {
      // Coalesced motion is still waiting for its animation frame when the
      // desktop reports a different document.
      content.dispatchEvent(pointerEvent('pointermove', { clientX: 80, clientY: 25, buttons: 1 }));
      state.listener(
        streamFrame({
          seq: 2,
          documentId: 'd2',
          url: 'https://next.test/',
          title: 'Next',
          canGoBack: true,
          image: undefined,
        })
      );
    });
    assert.equal(document.querySelector('.browser-pane-address').value, 'https://next.test/');
    assert.equal(document.querySelector('button[aria-label="Back"]').disabled, false);
    await flush();
    const sent = pointers(state);
    assert.deepEqual(
      sent.map((input) => input.phase),
      ['mouseReleased'],
      'pending move dropped, press released'
    );
    assert.equal(sent[0].documentId, 'd1');
    state.controls.length = 0;
    await act(async () => content.dispatchEvent(pointerEvent('pointermove', { clientX: 20, clientY: 20, buttons: 0 })));
    await flush();
    assert.equal(pointers(state)[0].documentId, 'd2');
  } finally {
    await pane.unmount();
  }
});

test('after a resize input is refused, not mis-mapped, until pixels at the new size arrive; the old image stays', async () => {
  const state = fakeApi();
  const pane = await mount();
  try {
    const content = await showFrame(state);
    const src = document.querySelector('.browser-remote-content img').getAttribute('src');
    const click = () =>
      act(async () => {
        content.dispatchEvent(pointerEvent('pointerdown', { clientX: 50, clientY: 25, button: 0, buttons: 1 }));
        content.dispatchEvent(pointerEvent('pointerup', { clientX: 50, clientY: 25, button: 0, buttons: 0 }));
        content.dispatchEvent(
          new window.WheelEvent('wheel', { bubbles: true, cancelable: true, clientX: 50, clientY: 25, deltaY: 40 })
        );
      });
    const pageInput = () =>
      state.controls.map(({ input }) => input).filter((input) => input.type === 'pointer' || input.type === 'wheel');

    // The host resized the page: its facts describe no picture yet (0×0).
    await act(async () =>
      state.listener(
        streamFrame({ seq: 2, image: undefined, width: 0, height: 0, viewportWidth: 0, viewportHeight: 0 })
      )
    );
    await flush();
    assert.equal(document.querySelector('.browser-remote-content img').getAttribute('src'), src, 'the old image stays');
    state.controls.length = 0;
    await click();
    await flush();
    assert.deepEqual(pageInput(), [], 'no click or scroll is mapped through the old geometry');

    // Facts that describe a picture of another size than the one shown refuse input too.
    await act(async () => state.listener(streamFrame({ seq: 3, image: undefined, width: 120, height: 60 })));
    await flush();
    await click();
    await flush();
    assert.deepEqual(pageInput(), []);

    // Pixels at the new size: 120×60 of a 240×120 viewport in the 200×100 box.
    await act(async () =>
      state.listener(streamFrame({ seq: 4, width: 120, height: 60, viewportWidth: 240, viewportHeight: 120 }))
    );
    await flush();
    await click();
    await flush();
    const sent = pageInput();
    assert.deepEqual(
      sent.map((input) => (input.type === 'wheel' ? 'wheel' : input.phase)),
      ['mousePressed', 'mouseReleased', 'wheel']
    );
    assert.deepEqual([sent[0].x, sent[0].y], [60, 30], 'mapped through the new picture');
  } finally {
    await pane.unmount();
  }
});

test('a page-changed control error is not shown, and a reconnect restarts the stream', async () => {
  const state = fakeApi();
  window.mixdogDesktop.remoteBrowserControl = async () => {
    throw new Error('Browser page changed; input was not sent.');
  };
  const pane = await mount();
  try {
    await showFrame(state);
    await act(async () => document.querySelector('button[aria-label="Reload"]').click());
    await flush();
    assert.equal(document.querySelector('.error-notice'), null);
    const count = state.streams.length;
    await act(async () => window.dispatchEvent(new window.Event('mixdog:remote-connection-ready')));
    assert.equal(state.streams.length, count + 1);
    assert.ok(state.streams.at(-1)[1]);
  } finally {
    await pane.unmount();
  }
});

async function withTabStrip(body) {
  const state = fakeApi();
  const tabsSeen = { watch: [], opened: [], closed: [], push: null };
  const list = [
    { id: 'main-browser-a', title: 'Alpha', url: 'https://a.test/', loading: false },
    { id: 'main-browser-b', title: 'Beta', url: 'https://b.test/', loading: false },
  ];
  Object.assign(window.mixdogDesktop, {
    remoteBrowserTabs: async (watch) => {
      tabsSeen.watch.push(watch);
      return list;
    },
    onRemoteBrowserTabs: (listener) => {
      tabsSeen.push = listener;
      return () => {
        tabsSeen.push = null;
      };
    },
    remoteBrowserOpenTab: async (url) => {
      tabsSeen.opened.push(url);
      return { id: 'main-browser-c', title: '', url, loading: true };
    },
    remoteBrowserCloseTab: async (id) => {
      tabsSeen.closed.push(id);
    },
  });
  const pane = await mount({ sessionId: 'main-browser-a', active: true });
  try {
    await flush();
    await body({ state, tabsSeen, list });
  } finally {
    await pane.unmount();
  }
  return tabsSeen;
}

test('a browserParity host adds a tab strip that watches the host’s tabs until the pane unmounts', async () => {
  const tabsSeen = await withTabStrip(async ({ state, tabsSeen }) => {
    assert.deepEqual(tabsSeen.watch, [true]);
    assert.deepEqual(tabIds(), ['main-browser-a', 'main-browser-b']);
    assert.equal(state.streams.at(-1)[0], 'main-browser-a');
  });
  assert.deepEqual(tabsSeen.watch, [true, false]);
});

test('a browserParity host’s tab selection retargets this client’s stream and stops the old one', async () => {
  await withTabStrip(async ({ state }) => {
    await act(async () => document.querySelectorAll('[role="tab"]')[1].click());
    await flush();
    assert.equal(state.streams.at(-1)[0], 'main-browser-b');
    assert.ok(state.streams.some(([id, options]) => id === 'main-browser-a' && options === null));
  });
});

test('a pushed tab list replaces the strip', async () => {
  await withTabStrip(async ({ tabsSeen, list }) => {
    await act(async () => tabsSeen.push([list[1]]));
    assert.deepEqual(tabIds(), ['main-browser-b']);
  });
});

test('“+” waits for an address, then opens and follows the new tab', async () => {
  await withTabStrip(async ({ state, tabsSeen }) => {
    await openNewTab('example.com');
    assert.equal(tabsSeen.opened.length, 1);
    assert.match(tabsSeen.opened[0], /example\.com/);
    assert.equal(state.streams.at(-1)[0], 'main-browser-c');
  });
});

test('closing a tab on a browserParity host asks the host to close it', async () => {
  await withTabStrip(async ({ tabsSeen }) => {
    await act(async () => document.querySelector('button[aria-label="Close tab: Beta"]').click());
    await flush();
    assert.deepEqual(tabsSeen.closed, ['main-browser-b']);
  });
});

async function withPhoneTabs(sessionId, body) {
  const state = fakeApi();
  const opened = [];
  const seen = tabHost([
    { id: 'main-browser-a', title: 'A', url: 'https://a.test/', loading: false },
    { id: 'main-browser-b', title: 'B', url: 'https://b.test/', loading: false },
  ]);
  Object.assign(window.mixdogDesktop, {
    remoteBrowserOpenTab: async (url) => {
      opened.push(url);
      return { id: 'main-browser-new', title: 'New', url, loading: true };
    },
  });
  const restoreAgent = phoneUserAgent();
  const pane = await mount({ sessionId, active: true });
  try {
    await body({ state, opened, seen, pane });
  } finally {
    restoreAgent();
    await pane.unmount();
  }
}

test('phone: a conversation browser offers no new tab and keeps its page across hide/reopen', async () => {
  await withPhoneTabs('s', async ({ state, opened, seen, pane }) => {
    await showFrame(state);
    await flush();
    assert.deepEqual(tabIds(), ['s']);
    assert.equal(document.querySelector('button[aria-label="New tab"]'), null);
    assert.equal(selectedTabId(), 's');

    await pane.rerender({ sessionId: 's', active: false });
    await pane.rerender({ sessionId: 's', active: true });
    await flush();
    assert.deepEqual(tabIds(), ['s']);
    assert.equal(selectedTabId(), 's');
    assert.equal(state.streams.at(-1)[0], 's');
    assert.equal(opened.length, 0);
    assert.deepEqual(seen.watch, []);
  });
});

test('phone: the main browser still creates tabs', async () => {
  await withPhoneTabs('main-browser-a', async ({ opened }) => {
    await flush();
    await openNewTab('example.com');
    assert.equal(opened.length, 1);
    assert.equal(selectedTabId(), 'main-browser-new');
  });
});

const strip = (...tabs) =>
  tabs.map(([id, active]) => ({
    id,
    title: `T ${id}`,
    url: `https://${id}.test/`,
    active,
    loading: false,
    kind: 'page',
  }));

async function withSessionTabs(body) {
  const state = fakeApi();
  const { PANE_DOCK_CLOSE_EVENT } = await import('./pane-dock-chrome.tsx');
  window.mixdogDesktop.remoteBrowserSessionTabs = true;
  const closes = [];
  const onClose = (event) => closes.push(event.detail.surface);
  window.addEventListener(PANE_DOCK_CLOSE_EVENT, onClose);
  const restoreAgent = phoneUserAgent();
  const pane = await mount({ sessionId: 's', active: true });
  const showTabs = async (seq, ...tabs) => {
    await act(async () => state.listener(streamFrame({ seq, tabs: strip(...tabs) })));
    await flush();
  };
  const sent = () => state.controls.map(({ sessionId, input }) => [sessionId, input.type, input.tabId]);
  const closeTab = (title) =>
    act(async () => document.querySelector(`button[aria-label="Close tab: ${title}"]`).click());
  try {
    await body({ state, pane, closes, showTabs, sent, closeTab });
  } finally {
    window.removeEventListener(PANE_DOCK_CLOSE_EVENT, onClose);
    delete window.mixdogDesktop.remoteBrowserSessionTabs;
    restoreAgent();
    await pane.unmount();
  }
}

test('phone: “+” asks the host for a tab in this conversation’s own browser and the strip follows the host', async () => {
  await withSessionTabs(async ({ showTabs, sent }) => {
    await showTabs(1, ['p1', true]);
    assert.deepEqual(tabIds(), ['p1']);
    await act(async () => document.querySelector('button[aria-label="New tab"]').click());
    assert.deepEqual(sent(), [['s', 'new-tab', undefined]]);
    await showTabs(2, ['p1', false], ['p2', true]);
    assert.deepEqual(tabIds(), ['p1', 'p2']);
    assert.equal(selectedTabId(), 'p2');
  });
});

test('phone: tapping a session tab selects it on the host and the strip follows the host’s frame', async () => {
  await withSessionTabs(async ({ showTabs, sent }) => {
    await showTabs(1, ['p1', false], ['p2', true]);
    await act(async () => document.querySelector('[role="tab"][data-page-id="p1"]').click());
    assert.deepEqual(sent().at(-1), ['s', 'select-tab', 'p1']);
    await showTabs(2, ['p1', true], ['p2', false]);
    assert.equal(selectedTabId(), 'p1');
  });
});

test('phone: hide and reopen bring the session strip back from the stream', async () => {
  await withSessionTabs(async ({ pane, showTabs }) => {
    await showTabs(1, ['p1', true], ['p2', false]);
    await pane.rerender({ sessionId: 's', active: false });
    await pane.rerender({ sessionId: 's', active: true });
    await showTabs(2, ['p1', true], ['p2', false]);
    assert.deepEqual(tabIds(), ['p1', 'p2']);
    assert.equal(selectedTabId(), 'p1');
  });
});

test('phone: × closes a session tab on the host and leaves the panel open', async () => {
  await withSessionTabs(async ({ state, showTabs, sent, closes, closeTab }) => {
    await showTabs(1, ['p1', true], ['p2', false]);
    state.closeReply = () => ({ remainingTabs: 1 });
    await closeTab('T p2');
    assert.deepEqual(sent().at(-1), ['s', 'close-tab', 'p2']);
    assert.deepEqual(closes, []);
  });
});

test('phone: closing the last session tab also closes the panel', async () => {
  await withSessionTabs(async ({ state, showTabs, sent, closes, closeTab }) => {
    await showTabs(1, ['p1', true]);
    state.closeReply = () => ({ remainingTabs: 0 });
    await closeTab('T p1');
    assert.deepEqual(sent().at(-1), ['s', 'close-tab', 'p1']);
    assert.deepEqual(closes, ['browser']);
  });
});

for (const race of [
  {
    name: 'the PC adds a tab while the close is pending: the panel stays',
    strip: [['p1', true]],
    remaining: 1,
    closes: [],
  },
  {
    name: 'the PC removed the other tab before the next frame: the real last tab closes the panel',
    strip: [
      ['p1', true],
      ['p2', false],
    ],
    remaining: 0,
    closes: ['browser'],
  },
]) {
  test(`phone: closing a conversation tab is decided by the host's remaining count (${race.name})`, async () => {
    await withSessionTabs(async ({ state, showTabs, closes, closeTab }) => {
      await showTabs(1, ...race.strip);
      state.closeReply = () => ({ remainingTabs: race.remaining });
      await closeTab('T p1');
      await flush();
      assert.deepEqual(closes, race.closes);
    });
  });
}

function tabHost(list) {
  const seen = { watch: [], closed: [], log: [] };
  const stream = window.mixdogDesktop.remoteBrowserStream;
  Object.assign(window.mixdogDesktop, {
    remoteBrowserStream: (sessionId, options) => {
      seen.log.push(`stream:${sessionId}:${options ? 'on' : 'off'}`);
      return stream(sessionId, options);
    },
    remoteBrowserTabs: async (watch) => {
      seen.watch.push(watch);
      return list;
    },
    onRemoteBrowserTabs: () => () => {},
    remoteBrowserCloseTab: async (id) => {
      seen.log.push(`close:${id}`);
      seen.closed.push(id);
    },
  });
  return seen;
}

test('closing the streamed tab leaves it for a neighbour and is not restarted after the release', async () => {
  const state = fakeApi();
  const seen = tabHost([
    { id: 'main-browser-a', title: 'Alpha', url: 'https://a.test/', loading: false },
    { id: 'main-browser-b', title: 'Beta', url: 'https://b.test/', loading: false },
    { id: 'main-browser-c', title: 'Gamma', url: 'https://c.test/', loading: false },
  ]);
  const pane = await mount({ sessionId: 'main-browser-a', active: true });
  try {
    await flush();
    // A sibling that is not streamed closes without moving the stream.
    const streamed = state.streams.length;
    await act(async () => document.querySelector('button[aria-label="Close tab: Gamma"]').click());
    await flush();
    assert.deepEqual(seen.closed, ['main-browser-c']);
    assert.equal(state.streams.length, streamed);
    assert.equal(document.querySelectorAll('[role="tab"]').length, 2);

    seen.log.length = 0;
    await act(async () => document.querySelector('button[aria-label="Close tab: Alpha"]').click());
    await flush();
    assert.deepEqual(seen.closed, ['main-browser-c', 'main-browser-a']);
    const release = seen.log.indexOf('close:main-browser-a');
    assert.ok(release >= 0);
    assert.ok(seen.log.includes('stream:main-browser-a:off'));
    assert.ok(!seen.log.slice(release).includes('stream:main-browser-a:on'), 'the released page is not restarted');
    assert.equal(state.streams.at(-1)[0], 'main-browser-b');
    assert.ok(state.streams.at(-1)[1]);
    assert.deepEqual(
      [...document.querySelectorAll('[role="tab"]')].map((tab) => [
        tab.getAttribute('data-page-id'),
        tab.getAttribute('aria-selected'),
      ]),
      [['main-browser-b', 'true']]
    );
    // A frame for the released page no longer reaches this client.
    await act(async () => state.listener(streamFrame({ sessionId: 'main-browser-a', seq: 7 })));
    await flush();
    assert.ok(!state.acks.some(([id]) => id === 'main-browser-a'));
  } finally {
    await pane.unmount();
  }
});

test('Close Others from a tab not streamed moves the stream to it, never over a tab being closed', async () => {
  const state = fakeApi();
  const seen = tabHost(
    ['a', 'b', 'c'].map((id) => ({
      id: `main-browser-${id}`,
      title: id,
      url: `https://${id}.test/`,
      loading: false,
    }))
  );
  const pane = await mount({ sessionId: 'main-browser-a', active: true });
  try {
    await flush();
    await openTabMenu(document.querySelector('[data-page-id="main-browser-c"]'));
    await pickTabMenu('Close Others');
    await flush();
    assert.deepEqual(seen.closed, ['main-browser-a', 'main-browser-b']);
    assert.equal(state.streams.at(-1)[0], 'main-browser-c');
    assert.ok(!seen.log.includes('stream:main-browser-b:on'));
    assert.deepEqual(tabIds(), ['main-browser-c']);
  } finally {
    await pane.unmount();
  }
});

test('closing the only tab asks the side panel to close and keeps the host page; a non-last close does not', async () => {
  fakeApi();
  const seen = tabHost([
    { id: 'main-browser-a', title: 'Alpha', url: 'https://a.test/', loading: false },
    { id: 'main-browser-b', title: 'Beta', url: 'https://b.test/', loading: false },
  ]);
  const requests = [];
  const onClose = (event) => requests.push(event.detail.surface);
  window.addEventListener('mixdog:pane-dock-close', onClose);
  const pane = await mount({ sessionId: 'main-browser-a', active: true });
  try {
    await flush();
    await act(async () => document.querySelector('button[aria-label="Close tab: Beta"]').click());
    await flush();
    assert.deepEqual(seen.closed, ['main-browser-b']);
    assert.deepEqual(requests, []);
    await act(async () => document.querySelector('button[aria-label="Close tab: Alpha"]').click());
    await flush();
    assert.deepEqual(requests, ['browser']);
    assert.deepEqual(seen.closed, ['main-browser-b']);
  } finally {
    window.removeEventListener('mixdog:pane-dock-close', onClose);
    await pane.unmount();
  }
});

test('panes share one host-side tab watch that stops with the last pane', async () => {
  fakeApi();
  const seen = tabHost([{ id: 'main-browser-a', title: 'Alpha', url: 'https://a.test/', loading: false }]);
  const first = await mount({ sessionId: 'main-browser-a', active: true });
  const second = await mount({ sessionId: 'main-browser-b', active: true });
  try {
    await flush();
    assert.deepEqual(seen.watch, [true, true]);
    await first.unmount();
    assert.deepEqual(seen.watch, [true, true]);
    await second.rerender({ sessionId: 'main-browser-b', active: false });
    assert.deepEqual(seen.watch, [true, true, false]);
    await second.rerender({ sessionId: 'main-browser-b', active: true });
    await flush();
    assert.deepEqual(seen.watch, [true, true, false, true]);
  } finally {
    await first.unmount().catch(() => {});
    await second.unmount();
  }
  assert.deepEqual(seen.watch, [true, true, false, true, false]);
});

test('off the phone the remote pane keeps its own layout: no header row, keyboard + ⋯ in the toolbar', async () => {
  fakeApi();
  const pane = await mount({ sessionId: 'main-browser-a', active: true });
  try {
    await flush();
    // The phone sheet's PC-style header row and its ⋯-folded controls are phone-only.
    assert.equal(document.querySelector('.dock-header-row'), null);
    assert.equal(document.querySelector('.browser-pane-popup-tabs'), null);
    const toolbar = document.querySelector('.browser-pane-toolbar');
    assert.ok(toolbar.querySelector('.browser-remote-keyboard-button'), 'keyboard button stays in the toolbar');
    assert.equal(toolbar.querySelector('.browser-pane-import-button'), null);
  } finally {
    await pane.unmount();
  }
});
test('a chat link opened before and while the pane is mounted navigates the host page', async () => {
  const state = fakeApi();
  const { requestBrowserPage } = await import('./browser-page-request.ts');
  const url = 'https://github.com/tribgames/mixdog/issues/new?title=x';
  // The tap reveals the pane in the same press: the address arrives first.
  requestBrowserPage('link-session', url);
  const pane = await mount({ sessionId: 'link-session', active: true });
  try {
    await flush();
    const navigations = () =>
      state.controls
        .filter(({ input }) => input.type === 'navigate')
        .map(({ sessionId, input }) => [sessionId, input.url]);
    assert.deepEqual(navigations(), [['link-session', url]]);
    assert.equal(document.querySelector('.browser-pane-address').value, url);

    // A second link while the pane is open, and a remount, never replay the first.
    await act(async () => requestBrowserPage('link-session', 'https://example.test/next'));
    await flush();
    assert.deepEqual(navigations().at(-1), ['link-session', 'https://example.test/next']);
    await pane.rerender({ sessionId: 'link-session', active: false });
    await pane.rerender({ sessionId: 'link-session', active: true });
    await flush();
    assert.equal(navigations().length, 2);
  } finally {
    await pane.unmount();
  }
});

test('the default layout never sends a viewport control: renewals carry only the frame bound', async () => {
  const state = fakeApi();
  let box = { width: 390, height: 700 };
  const original = window.HTMLElement.prototype.getBoundingClientRect;
  window.HTMLElement.prototype.getBoundingClientRect = function boundingRect() {
    if (!this.classList.contains('browser-remote-content')) return original.call(this);
    return { left: 0, top: 0, x: 0, y: 0, right: box.width, bottom: box.height, ...box, toJSON() {} };
  };
  const viewports = () => state.controls.filter(({ input }) => input.type === 'viewport');
  try {
    for (const drive of [false, true]) {
      if (drive) window.mixdogDesktop.remoteBrowserDrive = true;
      const pane = await mount();
      await flush();
      box = { width: 700, height: 390 };
      await act(async () => {
        window.dispatchEvent(new window.Event('orientationchange'));
        window.dispatchEvent(new window.Event('resize'));
      });
      await act(async () => wait(STREAM_RENEW_MS));
      await act(async () => state.renew());
      await flush();
      assert.deepEqual(viewports(), [], drive ? 'a browserDrive host is not driven' : 'an older host neither');
      assert.ok(
        state.streams.every(([, options]) => !options || !('fit' in options)),
        'and nothing is fitted'
      );
      assert.deepEqual(state.streams.at(-1)[1], { maxWidth: 700, maxHeight: 390 });
      await pane.unmount();
      box = { width: 390, height: 700 };
    }
  } finally {
    window.HTMLElement.prototype.getBoundingClientRect = original;
  }
});

test('a leave confirmation on the page is shown over it and answered for its document', async () => {
  const state = fakeApi();
  const pane = await mount();
  try {
    const content = await showFrame(state);
    const leaving = { id: 'leave_1', type: 'beforeunload', message: '' };
    await act(async () => state.listener(streamFrame({ seq: 2, image: undefined, dialog: leaving })));
    await flush();
    const card = document.querySelector('.browser-page-prompt');
    assert.ok(card, 'the card is shown');
    assert.match(card.textContent, /Leave site\?/);
    assert.equal(content.contains(card), false, 'never inside the input surface, so a tap on it is not page input');

    const buttons = () => [...document.querySelectorAll('.browser-page-prompt button')];
    await act(async () =>
      buttons()
        .find((button) => button.textContent === 'Leave')
        .click()
    );
    await flush();
    const answers = () => state.controls.filter(({ input }) => input.type === 'answer-dialog');
    assert.deepEqual(answers().at(-1), {
      sessionId: 's',
      input: { type: 'answer-dialog', requestId: 'leave_1', accept: true, promptText: '', documentId: 'd1' },
    });
    assert.equal(
      state.controls.filter(({ input }) => input.type === 'pointer').length,
      0,
      'answering sent nothing to the page'
    );

    // A new question is a new card; staying answers it so.
    await act(async () =>
      state.listener(streamFrame({ seq: 3, image: undefined, dialog: { ...leaving, id: 'leave_2' } }))
    );
    await flush();
    await act(async () =>
      buttons()
        .find((button) => button.textContent === 'Cancel')
        .click()
    );
    await flush();
    assert.deepEqual(answers().at(-1).input, {
      type: 'answer-dialog',
      requestId: 'leave_2',
      accept: false,
      documentId: 'd1',
    });

    // Once the host stops offering it, the card goes.
    await act(async () => state.listener(streamFrame({ seq: 4, image: undefined })));
    await flush();
    assert.equal(document.querySelector('.browser-page-prompt'), null);
  } finally {
    await pane.unmount();
  }
});

test('on a narrow screen the More menu always exists and carries Open in system browser', async () => {
  const state = fakeApi();
  const opened = [];
  window.mixdogDesktop.openExternal = async (url) => opened.push(url);
  window.matchMedia = (query) => ({
    matches: query.includes('max-width: 640px'),
    addEventListener() {},
    removeEventListener() {},
  });
  const pane = await mount({ sessionId: 's', active: true });
  try {
    await showFrame(state);
    await flush();
    assert.equal(document.querySelector('button[aria-label="Open in system browser"]'), null);
    const menu = document.querySelector('[aria-label="More actions"]');
    assert.ok(menu, 'the overflow menu exists without credentials or import');
    await act(async () => menu.click());
    const item = [...document.querySelectorAll('[role="menuitem"]')].find((node) =>
      /Open in system browser/.test(node.textContent)
    );
    assert.ok(item);
    await act(async () => item.click());
    assert.deepEqual(opened, ['https://example.test/']);
  } finally {
    delete window.matchMedia;
    await pane.unmount();
  }
});

test('stored-login suggestions come from the host and filling names only the credential id', async () => {
  const state = fakeApi();
  const filled = [];
  Object.assign(window.mixdogDesktop, {
    browserCredentialSuggestions: async () => [{ id: 'c'.repeat(24), label: 'alice@example.com' }],
    browserCredentialFill: async (sessionId, credentialId) => {
      filled.push([sessionId, credentialId]);
      return { usernameFilled: true, passwordFilled: true };
    },
  });
  const pane = await mount({ sessionId: 's', active: true });
  try {
    await showFrame(state);
    await flush();
    const menu = document.querySelector('[aria-label="More actions"]');
    assert.ok(menu, 'the overflow menu appears once a suggestion exists');
    await act(async () => menu.click());
    const item = [...document.querySelectorAll('[role="menuitem"]')].find((node) =>
      /stored credentials/.test(node.textContent)
    );
    await act(async () => item.click());
    await flush();
    assert.deepEqual(filled, [['s', 'c'.repeat(24)]]);
  } finally {
    await pane.unmount();
  }
});

test("the page's open list stands in the picture, and its choice goes to the page", () =>
  withPane(async ({ state }) => {
    await showFrame(state);
    const picture = document.querySelector('.browser-remote-content img').getBoundingClientRect();
    document.querySelector('.browser-remote-stage').getBoundingClientRect = () => picture;
    const box = { x: 20, y: 10, width: 60, height: 10 };
    const list = {
      ...{ id: 'list_1', kind: 'select', box, viewport: { width: 400, height: 300 }, selected: 0 },
      options: [{ label: 'one' }, { label: 'two' }],
    };
    const options = () => [...document.querySelectorAll('.browser-page-list [role=option]')];
    await act(async () => state.listener(streamFrame({ seq: 3, image: undefined, list })));
    await flush();
    assert.deepEqual(
      options().map((option) => option.textContent),
      ['one', 'two']
    );
    state.controls.length = 0;
    await act(async () => options()[1].click());
    await flush();
    assert.deepEqual(
      state.controls.map(({ input }) => input),
      [{ type: 'choose-option', requestId: 'list_1', index: 1, documentId: 'd1' }]
    );
    await act(async () => state.listener(streamFrame({ seq: 4, image: undefined })));
    assert.equal(options().length, 0);
  }));

test('a stream that starts over counts from the start again, and is believed', () =>
  withPane(async ({ state }) => {
    await showFrame(state);
    await act(async () => state.listener(streamFrame({ seq: 40, title: 'Before' })));
    await act(async () => state.listener(streamFrame({ seq: 1, canGoBack: true })));
    await flush();
    assert.equal(document.querySelector('[aria-label="Back"]').disabled, false);
  }));
