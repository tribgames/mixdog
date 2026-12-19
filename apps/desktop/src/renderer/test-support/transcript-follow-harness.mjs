import React from 'react';

import { installTestDom } from './test-dom.mjs';

/** The end of the touch the helpers below start (contact 0). */
export const lift = () => ({ touches: [], changedTouches: [{ identifier: 0 }] });

function FollowHarness({ useTranscriptFollow, hookOptions, sessionKey, leafTag, leafId, onFollow }) {
  const viewport = React.useRef(null);
  const content = React.useRef(null);
  onFollow(useTranscriptFollow({ viewport, content, sessionKey, ...hookOptions }));
  return React.createElement(
    'div',
    { ref: viewport },
    React.createElement('div', { ref: content }, React.createElement(leafTag, { id: leafId }, 'rows'))
  );
}

export async function mountFollowHook({
  sessionKey,
  leafTag = 'p',
  leafId = 'row',
  clock,
  navigator,
  mutationObserver = false,
  hookOptions = {},
  globals = {},
  pane = '',
}) {
  const [{ createRoot }, followModule, { PaneKeyContext }] = await Promise.all([
    import('react-dom/client'),
    import('../use-transcript-follow.ts'),
    import('../pane-key-context.ts'),
  ]);
  const { restore } = installTestDom(null, {
    html: "<div id='root'></div>",
    jsdom: { url: 'http://localhost/', pretendToBeVisual: true },
    expose: mutationObserver ? ['Element', 'MutationObserver'] : ['Element'],
    globals: { ...globals, ...(navigator ? { navigator } : {}) },
  });
  const realNow = Date.now;
  if (clock) Date.now = () => clock.now;
  const root = createRoot(document.getElementById('root'));
  let follow = null;
  let session = sessionKey;
  const onFollow = (next) => {
    follow = next;
  };
  const render = () =>
    React.act(async () =>
      root.render(
        React.createElement(
          PaneKeyContext.Provider,
          { value: pane },
          React.createElement(FollowHarness, {
            useTranscriptFollow: followModule.useTranscriptFollow,
            hookOptions,
            sessionKey: session,
            leafTag,
            leafId,
            onFollow,
          })
        )
      )
    );
  await render();
  const leaf = document.getElementById(leafId);
  return {
    React,
    leaf,
    viewport: leaf.parentElement.parentElement,
    registerGeometry: followModule.registerTranscriptScrollGeometry,
    get follow() {
      return follow;
    },
    /** The pane goes on to show another session. */
    enter: (next) => {
      session = next;
      return render();
    },
    frame: () => React.act(() => new Promise((resolve) => window.requestAnimationFrame(() => resolve()))),
    async dispose() {
      Date.now = realNow;
      await React.act(async () => root.unmount());
      restore();
    },
  };
}

export async function mountFollowRig({ sessionKey, startedAt }) {
  const VIEWPORT = 400;
  const clock = { now: startedAt };
  const state = { content: 2400, native: 2000 };
  const writes = [];
  const instance = {
    options: { anchorTo: 'end', followOnAppend: false },
    get targetWindow() {
      return window;
    },
    getTotalSize: () => state.content,
  };
  let endPinQueued = false;
  let endPinRaf = 0;
  let lastPinTarget = null;
  const cancelEndPin = () => {
    endPinQueued = false;
    lastPinTarget = null;
    if (endPinRaf) {
      window.cancelAnimationFrame(endPinRaf);
      endPinRaf = 0;
    }
  };
  const setAnchorBottomRef = {
    current: (bottom) => {
      instance.options.anchorTo = bottom ? 'end' : 'start';
      if (!bottom) cancelEndPin();
    },
  };
  let pin = null;
  const scrollToEndRef = { current: () => pin.request() };
  const mount = await mountFollowHook({ sessionKey, clock, hookOptions: { setAnchorBottomRef, scrollToEndRef } });
  const { React, viewport } = mount;
  const flush = () => React.act(async () => {});
  let release = () => {};
  const cleanup = async () => {
    cancelEndPin();
    release();
    await mount.dispose();
  };
  try {
    Object.defineProperty(viewport, 'scrollTop', {
      configurable: true,
      get: () => state.native,
      set: (value) => {
        writes.push(value);
        state.native = Math.min(Math.max(0, value), state.content - VIEWPORT);
      },
    });
    release = mount.registerGeometry(viewport, {
      viewportHeight: () => VIEWPORT,
      contentHeight: () => state.content,
      scrollTop: () => state.native,
      deviation: () => 0,
    });
    const pinNow = () => {
      endPinQueued = false;
      if (instance.options.anchorTo !== 'end') {
        lastPinTarget = null;
        return;
      }
      const maxTop = Math.max(0, state.content - VIEWPORT);
      const refBottom = lastPinTarget === null ? maxTop : Math.min(lastPinTarget, maxTop);
      if (mount.follow.hasScrollGesture() && viewport.scrollTop < refBottom - 2) {
        if (!endPinRaf) {
          endPinRaf = window.requestAnimationFrame(() => {
            endPinRaf = 0;
            pinNow();
          });
        }
        return;
      }
      lastPinTarget = maxTop;
      const before = viewport.scrollTop;
      if (Math.abs(before - maxTop) >= 0.5) viewport.scrollTop = maxTop;
      const landed = viewport.scrollTop;
      if (landed !== before) mount.follow.markProgrammaticScroll(landed, maxTop);
    };
    pin = {
      request: () => {
        if (endPinQueued) return;
        endPinQueued = true;
        queueMicrotask(() => {
          if (endPinQueued) pinNow();
        });
      },
    };
  } catch (error) {
    await cleanup();
    throw error;
  }
  return {
    React,
    viewport,
    VIEWPORT,
    state,
    writes,
    flush,
    frame: mount.frame,
    get follow() {
      return mount.follow;
    },
    enter: (next) => mount.enter(next),
    advance: (ms) => {
      clock.now += ms;
    },
    /** A streamed token grows the tail; a following timeline asks for the end. */
    grow: async (px) => {
      state.content += px;
      if (instance.options.anchorTo === 'end') pin.request();
      await flush();
    },
    cleanup,
  };
}

/** A followed tail in jsdom: 2400px of content in a 400px viewport. */
export async function tailHarness(sessionKey) {
  const state = {
    native: 2000,
    content: 2400,
    now: 200_000,
    restores: 0,
    get hook() {
      return mount.follow;
    },
  };
  const scrollToEndRef = { current: () => (state.restores += 1) };
  const mount = await mountFollowHook({
    sessionKey,
    clock: state,
    mutationObserver: true,
    hookOptions: { scrollToEndRef },
  });
  const { React, leaf: row, viewport } = mount;
  Object.defineProperty(viewport, 'scrollTop', { configurable: true, get: () => state.native, set: () => {} });
  // A 400px box whose right 12px are its scrollbar's track.
  Object.defineProperty(viewport, 'offsetWidth', { configurable: true, value: 400 });
  Object.defineProperty(viewport, 'clientWidth', { configurable: true, value: 388 });
  viewport.getBoundingClientRect = () => ({ left: 0, top: 0, right: 400, bottom: 400, width: 400, height: 400 });
  const release = mount.registerGeometry(viewport, {
    viewportHeight: () => 400,
    contentHeight: () => state.content,
    scrollTop: () => state.native,
    deviation: () => 0,
  });
  await React.act(async () => state.hook.handleScroll());
  state.now += 1_000;
  const pointerDown = (target, extra = {}) =>
    React.act(async () => state.hook.handlePointerDown({ target, currentTarget: viewport, button: 0, ...extra }));
  return {
    state,
    row,
    viewport,
    wheel: (event) =>
      React.act(() => {
        state.hook.handleWheel({ target: row, currentTarget: viewport, ...event });
      }),
    key: (event) =>
      React.act(() => {
        state.hook.handleKeyDown({ target: row, currentTarget: viewport, ...event });
      }),
    rearm: async () => {
      await React.act(async () => state.hook.arm());
      state.now += 1_000;
    },
    scroll: (top) => {
      state.native = top;
      return React.act(async () => state.hook.handleScroll());
    },
    /** Follow is let go of and the view moved up to `top` in one task: an animation frame between the two would find a
     *  view at the end with follow off and nothing of the reader's in flight, and take follow back. */
    pauseAt: (top) =>
      React.act(async () => {
        state.hook.pause();
        state.native = top;
        state.hook.handleScroll();
      }),
    /** The page changes under the reader: a node lands in the transcript. */
    mutate: () =>
      React.act(async () => {
        const node = document.createElement('span');
        viewport.appendChild(node);
        await Promise.resolve();
      }),
    pointerDown,
    /** A mouse press on the scrollbar's track. */
    pressBar: (extra = {}) => pointerDown(viewport, { pointerType: 'mouse', clientX: 394, ...extra }),
    act: (callback) => React.act(callback),
    frame: mount.frame,
    dispose: async () => {
      release();
      await mount.dispose();
    },
  };
}
