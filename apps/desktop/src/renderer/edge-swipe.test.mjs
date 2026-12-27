import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';
import { installEdgeSwipe } from './touch-gestures.ts';

function setup(edgeInset = 0, options = {}) {
  const dom = new JSDOM(
    '<div id="page"><pre id="code" style="overflow-x:auto">code</pre><div class="xterm" id="term">t</div><p id="text">hi</p></div>' +
      '<div id="frame"></div><div id="scrim"></div><div id="dock"></div>',
    { pretendToBeVisual: true }
  );
  const win = dom.window;
  const doc = win.document;
  doc.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  const code = doc.getElementById('code');
  Object.defineProperty(code, 'scrollWidth', { value: 900 });
  Object.defineProperty(code, 'clientWidth', { value: 300 });
  const state = { left: false, right: false };
  const calls = [];
  const frame = doc.getElementById('frame');
  frame.getBoundingClientRect = () => ({ width: 300 });
  const drawers = [
    {
      side: 'left',
      isOpen: () => state.left,
      setOpen: (open) => {
        state.left = open;
        calls.push(`left:${open}`);
      },
      element: () => frame,
      backdrop: () => doc.getElementById('scrim'),
    },
    {
      side: 'right',
      isOpen: () => state.right,
      setOpen: (open) => {
        state.right = open;
        calls.push(`right:${open}`);
      },
      element: () => doc.getElementById('dock'),
    },
  ];
  let clock = 0;
  const dispose = installEdgeSwipe(win, drawers, { now: () => clock, edgeInset, ...options });
  const tick = (ms) => {
    clock += ms;
  };
  return { win, doc, frame, state, calls, dispose, tick };
}

const TYPES = { pointerdown: 'touchstart', pointermove: 'touchmove', pointerup: 'touchend' };

function pointer(win, target, type, x, y = 100) {
  const event = new win.Event(TYPES[type], { bubbles: true, cancelable: true });
  const list = [{ identifier: 1, clientX: x, clientY: y }];
  Object.defineProperty(event, 'touches', { value: type === 'pointerup' ? [] : list });
  Object.defineProperty(event, 'changedTouches', { value: list });
  target.dispatchEvent(event);
  return event;
}
/** Drags in 4 steps of `dx` total, `ms` apart. */
function drag(env, target, fromX, dx, ms) {
  pointer(env.win, target, 'pointerdown', fromX);
  for (let step = 1; step <= 4; step += 1) {
    env.tick(ms);
    pointer(env.win, target, 'pointermove', fromX + (dx * step) / 4);
  }
  pointer(env.win, target, 'pointerup', fromX + dx);
}

test('an edge swipe opens the drawer and a swipe back closes it', () => {
  const env = setup();
  const text = env.doc.getElementById('text');
  drag(env, text, 5, 200, 50);
  assert.deepEqual(env.calls, ['left:true']);
  assert.equal(env.frame.style.transform, 'translateX(0%)');
  drag(env, text, 250, -200, 50);
  assert.deepEqual(env.calls, ['left:true', 'left:false']);
  env.dispose();
});

test('a tap on a button at the screen edge still activates it, files panel open or not', () => {
  for (const dockOpen of [false, true]) {
    const env = setup();
    env.state.right = dockOpen;
    const button = env.doc.createElement('button');
    env.doc.body.appendChild(button);
    let clicks = 0;
    button.addEventListener('click', () => {
      clicks += 1;
    });
    for (const x of [2, 12, env.win.innerWidth - 4]) {
      const down = pointer(env.win, button, 'pointerdown', x);
      pointer(env.win, button, 'pointerup', x);
      assert.equal(down.defaultPrevented, false);
      button.click();
    }
    assert.equal(clicks, 3);
    assert.deepEqual(env.calls, []);
    assert.equal(env.doc.querySelector('.edge-swipe-zone'), null, 'no overlay may sit on the edge');
    env.dispose();
  }
});
