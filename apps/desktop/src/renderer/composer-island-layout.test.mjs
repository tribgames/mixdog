import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act, useRef } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const resizeObservers = new Set();
const frames = new Map();
let nextFrameId = 0;

const { dom, restore } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Node', 'Element', 'HTMLElement', 'Event', 'MutationObserver', 'getComputedStyle', 'navigator'],
  globals: {
    ResizeObserver: class {
      constructor(callback) {
        this.callback = callback;
        this.targets = new Set();
      }
      observe(target) {
        this.targets.add(target);
        resizeObservers.add(this);
      }
      unobserve(target) {
        this.targets.delete(target);
      }
      disconnect() {
        this.targets.clear();
        resizeObservers.delete(this);
      }
    },
  },
});
after(restore);

dom.window.requestAnimationFrame = (callback) => {
  const id = ++nextFrameId;
  frames.set(id, callback);
  return id;
};
dom.window.cancelAnimationFrame = (id) => {
  frames.delete(id);
};
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { createRoot } = await import('react-dom/client');
const { ISLAND_COLLAPSE_GRACE_MS, rememberedSlotHeight, useIslandSlotPresence } = await import(
  './composer-island-layout.ts'
);

function flushFrames() {
  const due = [...frames.values()];
  frames.clear();
  for (const callback of due) callback(0);
}

function fireResize(entries) {
  for (const observer of [...resizeObservers]) {
    const matching = entries.filter((entry) => observer.targets.has(entry.target));
    if (matching.length > 0) observer.callback(matching, observer);
  }
}

function mountSlotFixture(t, { initialWidth = 600, initialHeight = 46 } = {}) {
  let width = initialWidth;
  let stageHeight = initialHeight;
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    frames.clear();
  });

  function Harness() {
    const slotRef = useRef(null);
    const islandRef = useRef(null);
    const heldHeightRef = useRef(0);
    const sessionIdRef = useRef('');
    const carriedHeightRef = useRef(0);
    useIslandSlotPresence(slotRef, islandRef, heldHeightRef, sessionIdRef, carriedHeightRef);
    return React.createElement(
      'div',
      { className: 'composer-region' },
      React.createElement(
        'div',
        {
          className: 'composer-island-slot',
          ref: (node) => {
            slotRef.current = node;
            if (node) {
              Object.defineProperty(node, 'clientWidth', { configurable: true, get: () => width });
            }
          },
        },
        React.createElement(
          'div',
          {
            className: 'composer-island-stage',
            ref: (node) => {
              if (node) {
                Object.defineProperty(node, 'clientWidth', { configurable: true, get: () => width });
                Object.defineProperty(node, 'offsetHeight', { configurable: true, get: () => stageHeight });
              }
            },
          },
          React.createElement(
            'div',
            { className: 'composer-island', 'data-mode': 'pill', ref: islandRef },
            React.createElement(
              'div',
              { className: 'composer-island-pill' },
              React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'Files')
            )
          )
        )
      )
    );
  }

  return {
    async mount() {
      await act(async () => root.render(React.createElement(Harness)));
      const slot = host.querySelector('.composer-island-slot');
      const island = host.querySelector('.composer-island');
      // Seed initial ResizeObserver measurements as a real browser delivers them on observe.
      fireResize([
        { target: slot, contentRect: { width, height: stageHeight } },
        { target: island, contentRect: { width: 200, height: stageHeight } },
      ]);
      // Arm post-first-frame transitions.
      await act(async () => flushFrames());
    },
    slot: () => host.querySelector('.composer-island-slot'),
    island: () => host.querySelector('.composer-island'),
    setGeometry(next) {
      if (next.width !== undefined) width = next.width;
      if (next.height !== undefined) stageHeight = next.height;
    },
  };
}

test('island slot snaps height immediately on width-induced wrap without 200ms data-motion easing', async (t) => {
  const view = mountSlotFixture(t, { initialWidth: 600, initialHeight: 46 });
  await view.mount();
  const slot = view.slot();
  const island = view.island();
  assert.equal(slot.style.getPropertyValue('--island-slot-height'), '46px');
  assert.equal(slot.hasAttribute('data-motion'), false);

  // Narrowing the dock wraps the island to 72px (ResizeObserver path).
  view.setGeometry({ width: 360, height: 72 });
  await act(async () => {
    fireResize([
      { target: slot, contentRect: { width: 360, height: 46 } },
      { target: island, contentRect: { width: 320, height: 72 } },
    ]);
  });
  assert.equal(slot.style.getPropertyValue('--island-slot-height'), '72px');
  assert.equal(slot.hasAttribute('data-motion'), false, 'width-induced wrap snaps without 200ms easing');

  // Same-frame fit mutation after a width change (e.g. useIslandFit setting data-fit) also snaps.
  view.setGeometry({ width: 300, height: 96 });
  await act(async () => {
    fireResize([{ target: slot, contentRect: { width: 300, height: 72 } }]);
    island.setAttribute('data-fit', 'compact');
  });
  assert.equal(slot.style.getPropertyValue('--island-slot-height'), '96px');
  assert.equal(slot.hasAttribute('data-motion'), false, 'fit mutation after width change snaps without easing');
});

test('island slot snaps height immediately on content height changes at steady width without motion easing', async (t) => {
  const view = mountSlotFixture(t, { initialWidth: 600, initialHeight: 46 });
  await view.mount();
  const slot = view.slot();
  const island = view.island();

  // Width changes without wrapping, then settles after a frame.
  view.setGeometry({ width: 520, height: 46 });
  await act(async () => {
    fireResize([{ target: slot, contentRect: { width: 520, height: 46 } }]);
    flushFrames();
  });
  assert.equal(slot.hasAttribute('data-motion'), false);

  // Content changes height at the new steady width (520px): snaps immediately with no data-motion.
  view.setGeometry({ height: 212 });
  await act(async () => {
    const approval = document.createElement('div');
    approval.className = 'composer-island-approval';
    island.setAttribute('data-mode', 'approval');
    island.append(approval);
  });
  assert.equal(slot.style.getPropertyValue('--island-slot-height'), '212px');
  assert.equal(slot.hasAttribute('data-motion'), false, 'content change at steady width snaps without easing');
});

test('while the dock or the slot eases, each frame leaves the island unmeasured; its size is read once at the end', async (t) => {
  const view = mountSlotFixture(t);
  await view.mount();
  const slot = view.slot();
  const island = view.island();
  const region = slot.closest('.composer-region');
  const animations = [];
  slot.animate = () => {
    const animation = { cancel() {}, pause() {}, onfinish: null };
    animations.push(animation);
    return animation;
  };
  let measured = 0;
  const setAttribute = slot.setAttribute.bind(slot);
  slot.setAttribute = (name, value) => {
    if (name === 'data-measuring') measured += 1;
    setAttribute(name, value);
  };
  const resized = (target, height) => ({ target, contentRect: { width: 600, height } });

  // A tray over the composer opens: only the dock grows.
  for (const height of [140, 150, 160]) await act(async () => fireResize([resized(region, height)]));
  assert.equal(measured, 0, 'a dock growing around the island');

  // A second line of segments: the slot eases to it, and the island is laid out in the height it has so far.
  view.setGeometry({ height: 72 });
  await act(async () => {
    island.querySelector('.composer-island-pill').append(document.createElement('button'));
  });
  assert.equal(animations.length, 1);
  measured = 0;
  for (const height of [50, 60, 70])
    await act(async () => fireResize([resized(slot, height), resized(island, height), resized(region, 114 + height)]));
  assert.equal(measured, 0, 'the easing of the slot itself');

  // The pill wrapped again on the way: the slot lands on what the island ended at.
  view.setGeometry({ height: 96 });
  await act(async () => animations[0].onfinish());
  assert.equal(measured, 1);
  assert.equal(slot.style.getPropertyValue('--island-slot-height'), '96px');
});

test('continuous A -> B drag and post-drag content changes all snap without motion easing', async (t) => {
  const view = mountSlotFixture(t, { initialWidth: 600, initialHeight: 46 });
  await view.mount();
  const slot = view.slot();
  const island = view.island();

  view.setGeometry({ width: 500, height: 46 });
  await act(async () => {
    fireResize([{ target: slot, contentRect: { width: 500, height: 46 } }]);
  });

  view.setGeometry({ width: 360, height: 72 });
  await act(async () => {
    flushFrames();
    island.setAttribute('data-fit', 'compact');
  });
  assert.equal(slot.style.getPropertyValue('--island-slot-height'), '72px');
  assert.equal(slot.hasAttribute('data-motion'), false, 'B wrap snaps without transition');

  view.setGeometry({ width: 320, height: 72 });
  await act(async () => {
    fireResize([{ target: slot, contentRect: { width: 320, height: 72 } }]);
  });
  view.setGeometry({ width: 280, height: 96 });
  await act(async () => {
    fireResize([{ target: slot, contentRect: { width: 280, height: 72 } }]);
    island.setAttribute('data-fit', 'tight');
  });
  assert.equal(slot.style.getPropertyValue('--island-slot-height'), '96px');
  assert.equal(slot.hasAttribute('data-motion'), false, 'rescheduled drag width C snaps on wrap');

  await act(async () => flushFrames());
  view.setGeometry({ height: 212 });
  await act(async () => {
    const approval = document.createElement('div');
    approval.className = 'composer-island-approval';
    island.setAttribute('data-mode', 'approval');
    island.append(approval);
  });
  assert.equal(slot.style.getPropertyValue('--island-slot-height'), '212px');
  assert.equal(slot.hasAttribute('data-motion'), false, 'content change after settling snaps without easing');
});

test('unrelated composer resize (data-card toggle) before ResizeObserver does not bounce the island slot to 0px', async (t) => {
  const animations = [];
  let regionHeight = 130; // 46px slot + 84px composer/model-line
  let slotHeight = 46;
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    frames.clear();
  });

  function Harness() {
    const slotRef = useRef(null);
    const islandRef = useRef(null);
    const heldHeightRef = useRef(0);
    const sessionIdRef = useRef('sub-1');
    const carriedHeightRef = useRef(0);
    useIslandSlotPresence(slotRef, islandRef, heldHeightRef, sessionIdRef, carriedHeightRef);
    return React.createElement(
      'div',
      {
        className: 'composer-region',
        ref: (node) => {
          if (node)
            node.getBoundingClientRect = () => ({
              height: regionHeight,
              width: 500,
              top: 0,
              left: 0,
              right: 500,
              bottom: regionHeight,
            });
        },
      },
      React.createElement(
        'div',
        {
          className: 'composer-island-slot',
          ref: (node) => {
            slotRef.current = node;
            if (node) {
              node.getBoundingClientRect = () => ({
                height: slotHeight,
                width: 500,
                top: 0,
                left: 0,
                right: 500,
                bottom: slotHeight,
              });
              node.animate = (keyframes) => {
                animations.push(keyframes);
                return { cancel() {}, pause() {}, onfinish: null };
              };
            }
          },
        },
        React.createElement(
          'div',
          {
            className: 'composer-island-stage',
            ref: (node) => {
              if (node) Object.defineProperty(node, 'offsetHeight', { configurable: true, get: () => 46 });
            },
          },
          React.createElement(
            'div',
            { className: 'composer-island', 'data-mode': 'pill', ref: islandRef },
            React.createElement(
              'div',
              { className: 'composer-island-pill' },
              React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'Todo 1/2')
            )
          )
        )
      )
    );
  }

  await act(async () => root.render(React.createElement(Harness)));
  await act(async () => flushFrames());
  const slot = host.querySelector('.composer-island-slot');
  const island = host.querySelector('.composer-island');
  assert.equal(slot.style.getPropertyValue('--island-slot-height'), '46px');
  assert.equal(animations.length, 0);

  // Composer flips data-card on (+46px, so region grows 130 -> 176) before ResizeObserver fires,
  // and a pill mutation lands in the same microtask turn.
  regionHeight = 176;
  await act(async () => {
    island.querySelector('.composer-island-seg').textContent = 'Todo 2/2';
  });
  assert.equal(slot.hasAttribute('data-motion'), false, 'unrelated composer growth must not animate the slot');
  assert.equal(animations.length, 0, 'slot must not bounce 46 -> 0 -> 46 on non-approval sibling resize');

  // An unsettled approval prompt hiding the composer (-130px) compensates by starting from painted + 130 = 176px.
  regionHeight = 46; // composer (130px) hidden via CSS display:none; only 46px slot remains before animation
  slotHeight = 46;
  const stage = host.querySelector('.composer-island-stage');
  Object.defineProperty(stage, 'offsetHeight', { configurable: true, get: () => 212 });
  await act(async () => {
    const wrap = document.createElement('div');
    wrap.className = 'composer-island-approval';
    const prompt = document.createElement('div');
    prompt.className = 'approval-prompt';
    wrap.append(prompt);
    island.setAttribute('data-mode', 'approval');
    island.append(wrap);
  });
  assert.equal(animations.length, 1, 'approval taking composer place animates smoothly');
  assert.deepEqual(
    animations[0],
    [{ '--island-slot-height': '176px' }, { '--island-slot-height': '212px' }],
    'approval entrance starts from painted slot + hidden composer height so total dock height holds'
  );
});

test('useIslandSlotPresence synchronously collapses the slot when routeSessionId clears before parent layout effects measure', async (t) => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const observations = [];
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });

  function IslandChild({ routeSessionId, hasPill, slotRef }) {
    const islandRef = useRef(null);
    const heldHeightRef = useRef(0);
    const sessionIdRef = useRef(routeSessionId);
    sessionIdRef.current = routeSessionId;
    const carriedHeightRef = useRef(0);
    useIslandSlotPresence(slotRef, islandRef, heldHeightRef, sessionIdRef, carriedHeightRef, routeSessionId);
    return React.createElement(
      'div',
      {
        className: 'composer-island-slot',
        ref: (node) => {
          slotRef.current = node;
          if (node) {
            node.getBoundingClientRect = () => ({
              height: hasPill ? 46 : 0,
              width: 500,
              top: 0,
              left: 0,
              right: 500,
              bottom: hasPill ? 46 : 0,
            });
          }
        },
      },
      React.createElement(
        'div',
        {
          className: 'composer-island-stage',
          ref: (node) => {
            if (node)
              Object.defineProperty(node, 'offsetHeight', { configurable: true, get: () => (hasPill ? 46 : 0) });
          },
        },
        React.createElement(
          'div',
          { className: 'composer-island', 'data-mode': hasPill ? 'pill' : 'empty', ref: islandRef },
          hasPill
            ? React.createElement(
                'div',
                { className: 'composer-island-pill' },
                React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'Git')
              )
            : null
        )
      )
    );
  }

  function Parent({ routeSessionId, hasPill }) {
    const slotRef = useRef(null);
    React.useLayoutEffect(() => {
      const slot = slotRef.current;
      observations.push({
        routeSessionId,
        presence: slot?.getAttribute('data-presence'),
        height: slot?.style.getPropertyValue('--island-slot-height'),
      });
    }, [routeSessionId]);
    return React.createElement(IslandChild, { routeSessionId, hasPill, slotRef });
  }

  await act(async () => root.render(React.createElement(Parent, { routeSessionId: 's1', hasPill: true })));
  assert.deepEqual(observations.at(-1), { routeSessionId: 's1', presence: 'open', height: '46px' });

  await act(async () => root.render(React.createElement(Parent, { routeSessionId: '', hasPill: false })));
  assert.deepEqual(
    observations.at(-1),
    { routeSessionId: '', presence: 'closed', height: '0px' },
    'parent layout effect must observe the collapsed slot in the same commit that hides the island'
  );
});

test('useIslandSlotPresence snaps closed on a new closeSnapKey, cancels grace/motion, and preserves ordinary closes', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const animations = [];
  let stageHeight = 46;
  let slotHeight = 46;
  const regionHeight = 140;
  let snaps = 0;
  const observations = [];
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    frames.clear();
  });

  function IslandChild({ sessionId, hasPill, pending = false, closeSnapKey, slotRef }) {
    const islandRef = useRef(null);
    const heldHeightRef = useRef(0);
    const sessionIdRef = useRef(sessionId);
    sessionIdRef.current = sessionId;
    const carriedHeightRef = useRef(0);
    useIslandSlotPresence(
      slotRef,
      islandRef,
      heldHeightRef,
      sessionIdRef,
      carriedHeightRef,
      sessionId,
      closeSnapKey,
      () => {
        snaps += 1;
      }
    );
    return React.createElement(
      'div',
      {
        className: 'composer-region',
        ref: (node) => {
          if (node) {
            node.getBoundingClientRect = () => ({
              height: regionHeight,
              width: 500,
              top: 0,
              left: 0,
              right: 500,
              bottom: regionHeight,
            });
          }
        },
      },
      React.createElement(
        'div',
        {
          className: 'composer-island-slot',
          ref: (node) => {
            slotRef.current = node;
            if (node) {
              node.getBoundingClientRect = () => ({
                height: slotHeight,
                width: 500,
                top: 0,
                left: 0,
                right: 500,
                bottom: slotHeight,
              });
              node.animate = (keyframes) => {
                const anim = {
                  keyframes,
                  cancelled: false,
                  onfinish: null,
                  pause() {},
                  cancel() {
                    this.cancelled = true;
                  },
                };
                animations.push(anim);
                return anim;
              };
            }
          },
        },
        React.createElement(
          'div',
          {
            className: 'composer-island-stage',
            ref: (node) => {
              if (node) Object.defineProperty(node, 'offsetHeight', { configurable: true, get: () => stageHeight });
            },
          },
          React.createElement(
            'div',
            { className: 'composer-island', 'data-mode': 'pill', ref: islandRef },
            React.createElement(
              'div',
              { className: 'composer-island-pill' },
              hasPill
                ? React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'Goal')
                : null,
              pending ? React.createElement('span', { hidden: true, 'data-island-pending': 'files' }) : null
            )
          )
        )
      )
    );
  }

  function Parent({ sessionId, hasPill, pending, closeSnapKey }) {
    const slotRef = useRef(null);
    React.useLayoutEffect(() => {
      const slot = slotRef.current;
      observations.push({
        closeSnapKey,
        presence: slot?.getAttribute('data-presence'),
        height: slot?.style.getPropertyValue('--island-slot-height'),
        motion: slot?.hasAttribute('data-motion'),
        snaps,
      });
    });
    return React.createElement(IslandChild, { sessionId, hasPill, pending, closeSnapKey, slotRef });
  }

  const render = (props) => act(async () => root.render(React.createElement(Parent, props)));

  await render({ sessionId: 'snap-goal-1', hasPill: true, closeSnapKey: '' });
  await act(async () => flushFrames());
  assert.equal(observations.at(-1).presence, 'open');
  assert.equal(rememberedSlotHeight('snap-goal-1'), 46);

  // New closeSnapKey while content remains keeps the slot open.
  await render({ sessionId: 'snap-goal-1', hasPill: true, closeSnapKey: 'sub-keep' });
  assert.equal(observations.at(-1).presence, 'open');
  assert.equal(snaps, 0);

  // New closeSnapKey when the last segment leaves snaps closed synchronously before parent layout effects.
  stageHeight = 0;
  await render({ sessionId: 'snap-goal-1', hasPill: false, closeSnapKey: 'sub-1' });
  assert.deepEqual(observations.at(-1), {
    closeSnapKey: 'sub-1',
    presence: 'closed',
    height: '0px',
    motion: false,
    snaps: 1,
  });
  assert.equal(rememberedSlotHeight('snap-goal-1'), 0);

  // Ordinary close without changing closeSnapKey still enters grace and does not fire onCloseSnap.
  stageHeight = 46;
  await render({ sessionId: 'snap-goal-1', hasPill: true, closeSnapKey: '' });
  slotHeight = 46;
  stageHeight = 0;
  await render({ sessionId: 'snap-goal-1', hasPill: false, closeSnapKey: '' });
  assert.equal(observations.at(-1).presence, 'open', 'non-submit close waits for observer/grace');
  const slot = host.querySelector('.composer-island-slot');
  assert.equal(slot.getAttribute('data-presence'), 'grace');
  assert.equal(snaps, 1);

  // Let grace expire into an in-flight closing animation, then retry the same closeSnapKey ('sub-1'):
  // the animation is cancelled immediately and the slot closes synchronously.
  animations.length = 0;
  await act(async () => t.mock.timers.tick(ISLAND_COLLAPSE_GRACE_MS));
  assert.equal(slot.getAttribute('data-presence'), 'closing');
  assert.equal(animations.length, 1);
  assert.equal(animations[0].cancelled, false);
  await render({ sessionId: 'snap-goal-1', hasPill: false, closeSnapKey: 'sub-1' });
  assert.equal(animations[0].cancelled, true, 'in-flight closing motion must be cancelled on snap close');
  assert.equal(slot.getAttribute('data-presence'), 'closed');
  assert.equal(slot.hasAttribute('data-motion'), false);
  assert.equal(snaps, 2);

  // Already-closed slot does not fire onCloseSnap again on another closeSnapKey.
  await render({ sessionId: 'snap-goal-1', hasPill: false, closeSnapKey: 'sub-2' });
  assert.equal(snaps, 2);

  // Re-open, seed remembered height, then remount as a reserved slot with a pending late segment:
  // closeSnapKey must not drop the reservation before the pending segment resolves.
  stageHeight = 46;
  await render({ sessionId: 'snap-goal-reserve', hasPill: true, closeSnapKey: '' });
  await act(async () => flushFrames());
  assert.equal(rememberedSlotHeight('snap-goal-reserve'), 46);
  await act(async () => root.render(null));
  await render({ sessionId: 'snap-goal-reserve', hasPill: false, pending: true, closeSnapKey: '' });
  await act(async () => flushFrames());
  const reservedSlot = host.querySelector('.composer-island-slot');
  assert.equal(reservedSlot.getAttribute('data-presence'), 'grace');
  assert.equal(reservedSlot.hasAttribute('data-reserved'), true);
  await render({ sessionId: 'snap-goal-reserve', hasPill: false, pending: true, closeSnapKey: 'sub-3' });
  assert.equal(reservedSlot.getAttribute('data-presence'), 'grace');
  assert.equal(reservedSlot.hasAttribute('data-reserved'), true);
});

test('closeSnapKey collapses an emptied slot during cleanup before a preceding sibling layout effect runs', async (t) => {
  const { SessionGoalHost, useGoalAfterSubmission } = await import('./session-goal-submission.ts');
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const siblingReads = [];
  const presenceWrites = [];
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    frames.clear();
  });

  const completedGoal = { id: 'g-sibling', status: 'complete', title: 'Done' };
  function GoalSeg({ goal }) {
    const visible = useGoalAfterSubmission(goal, 'sib-s1');
    return visible ? React.createElement('div', { className: 'session-goal-island' }, visible.title) : null;
  }

  function PrecedingSibling({ closeSnapKey }) {
    React.useLayoutEffect(() => {
      const slot = host.querySelector('.composer-island-slot');
      siblingReads.push({
        closeSnapKey,
        presence: slot?.getAttribute('data-presence') ?? null,
        height: slot?.style.getPropertyValue('--island-slot-height') ?? null,
        motion: slot?.hasAttribute('data-motion') ?? false,
      });
    });
    return React.createElement('div', { className: 'transcript-probe' });
  }

  function IslandChild({ routeSessionId, closeSnapKey, goal, hasOther, pending = false }) {
    const slotRef = useRef(null);
    const islandRef = useRef(null);
    const heldHeightRef = useRef(0);
    const sessionIdRef = useRef(routeSessionId);
    sessionIdRef.current = routeSessionId;
    const carriedHeightRef = useRef(0);
    useIslandSlotPresence(
      slotRef,
      islandRef,
      heldHeightRef,
      sessionIdRef,
      carriedHeightRef,
      routeSessionId,
      closeSnapKey
    );
    return React.createElement(
      'div',
      {
        className: 'composer-island-slot',
        ref: (node) => {
          slotRef.current = node;
          if (node && !node.__wrappedSetAttr) {
            node.__wrappedSetAttr = true;
            const orig = node.setAttribute.bind(node);
            node.setAttribute = (name, value) => {
              if (name === 'data-presence') presenceWrites.push(value);
              return orig(name, value);
            };
          }
        },
      },
      React.createElement(
        'div',
        {
          className: 'composer-island-stage',
          ref: (node) => {
            if (node) Object.defineProperty(node, 'offsetHeight', { configurable: true, get: () => 46 });
          },
        },
        React.createElement(
          'div',
          { className: 'composer-island', 'data-mode': 'pill', ref: islandRef },
          React.createElement(
            'div',
            { className: 'composer-island-pill' },
            React.createElement(
              SessionGoalHost,
              { submissionId: closeSnapKey },
              React.createElement(GoalSeg, { goal })
            ),
            hasOther
              ? React.createElement('button', { type: 'button', className: 'composer-island-seg' }, 'main')
              : null,
            pending ? React.createElement('span', { hidden: true, 'data-island-pending': 'branch' }) : null
          )
        )
      )
    );
  }

  const render = (props) =>
    act(async () =>
      root.render(
        React.createElement(
          React.Fragment,
          null,
          React.createElement(PrecedingSibling, { closeSnapKey: props.closeSnapKey }),
          React.createElement(IslandChild, props)
        )
      )
    );

  // When another segment remains, changing closeSnapKey must never write data-presence="closed" even momentarily.
  await render({ routeSessionId: 'sib-s1', closeSnapKey: '', goal: completedGoal, hasOther: true });
  await act(async () => flushFrames());
  presenceWrites.length = 0;
  await render({ routeSessionId: 'sib-s1', closeSnapKey: 'sub-keep', goal: completedGoal, hasOther: true });
  assert.equal(siblingReads.at(-1).presence, 'open');
  assert.equal(siblingReads.at(-1).height, '46px');
  assert.equal(presenceWrites.includes('closed'), false, 'remaining segment must prevent closing during cleanup');

  // When the retired completed goal is the last segment, the slot is already closed before PrecedingSibling setup runs.
  await render({ routeSessionId: 'sib-s1', closeSnapKey: '', goal: completedGoal, hasOther: false });
  assert.equal(siblingReads.at(-1).presence, 'open');
  await render({ routeSessionId: 'sib-s1', closeSnapKey: 'sub-close', goal: completedGoal, hasOther: false });
  assert.deepEqual(siblingReads.at(-1), {
    closeSnapKey: 'sub-close',
    presence: 'closed',
    height: '0px',
    motion: false,
  });

  // On a reserved slot waiting for a pending segment, cleanup leaves it reserved in grace.
  await render({ routeSessionId: 'sib-reserve', closeSnapKey: '', goal: completedGoal, hasOther: false });
  await act(async () => flushFrames());
  await act(async () => root.render(null));
  await render({ routeSessionId: 'sib-reserve', closeSnapKey: '', goal: null, hasOther: false, pending: true });
  await act(async () => flushFrames());
  await render({ routeSessionId: 'sib-reserve', closeSnapKey: 'sub-res', goal: null, hasOther: false, pending: true });
  assert.equal(siblingReads.at(-1).presence, 'grace');
  assert.equal(host.querySelector('.composer-island-slot').hasAttribute('data-reserved'), true);
});
