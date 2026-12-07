import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';
import { installEdgeSwipe } from '../../desktop/src/renderer/touch-gestures.ts';

// The phone's session drawer is the shared edge swipe. A touch's events keep
// going to the node it began on, even after a render takes that node out of the
// document (MDN Touch.target); these tests dispatch them there, as the WebView does.

function setup(open: boolean) {
  const { window: win } = new JSDOM(
    '<div id="transcript"><p id="message">streaming</p></div>' +
      '<div class="sidebar-drawer-frame"><button id="row">session</button></div><div class="sidebar-backdrop"></div>',
    { pretendToBeVisual: true }
  );
  const doc = win.document;
  doc.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  const frame = doc.querySelector<HTMLElement>('.sidebar-drawer-frame')!;
  frame.getBoundingClientRect = () => ({ width: 300 }) as DOMRect;
  const state = { open };
  let clock = 0;
  const dispose = installEdgeSwipe(
    win,
    [
      {
        side: 'left',
        isOpen: () => state.open,
        setOpen: (next) => {
          state.open = next;
        },
        element: () => frame,
        backdrop: () => doc.querySelector<HTMLElement>('.sidebar-backdrop'),
      },
    ],
    { now: () => clock }
  );
  const touch = (target: Element, type: string, x: number): void => {
    const event = new win.Event(type, { bubbles: true, cancelable: true });
    const point = { identifier: 7, target, clientX: x, clientY: 200 };
    const lifted = type === 'touchend' || type === 'touchcancel';
    Object.defineProperty(event, 'touches', { value: lifted ? [] : [point] });
    Object.defineProperty(event, 'changedTouches', { value: [point] });
    target.dispatchEvent(event);
  };
  /** Down at `from`, then slow steps to each x: no fling decides the snap. */
  const dragThrough = (target: Element, from: number, xs: number[]): void => {
    touch(target, 'touchstart', from);
    for (const x of xs) {
      clock += 200;
      touch(target, 'touchmove', x);
    }
  };
  /** Where the sheet and its scrim show: an inline paint, else the class for the state. */
  const shown = (): { sheet: string; scrim: string } => {
    const rest = state.open ? 'open' : 'closed';
    const transform = frame.style.transform;
    let sheet = 'midway';
    if (transform === '') sheet = rest;
    else if (transform === 'translateX(0%)') sheet = 'open';
    else if (transform === 'translateX(-100%)') sheet = 'closed';
    const opacity = doc.querySelector<HTMLElement>('.sidebar-backdrop')!.style.opacity;
    let scrim = 'midway';
    if (opacity === '') scrim = rest;
    else if (opacity === '1') scrim = 'open';
    else if (opacity === '0') scrim = 'closed';
    return { sheet, scrim };
  };
  return { doc, state, touch, dragThrough, shown, dispose };
}
type Env = ReturnType<typeof setup>;

/** Where a WebView may send the touch's events once its node left the document. */
const ROUTES: Array<[string, (env: Env, node: Element) => Element]> = [
  ['the detached node', (_env, node) => node],
  ['the document element', (env) => env.doc.documentElement],
];

for (const [route, to] of ROUTES) {
  test(`a drag-open whose touched message re-renders away settles when the lift reaches ${route}`, () => {
    const env = setup(false);
    const message = env.doc.getElementById('message')!;
    env.dragThrough(message, 5, [80, 160, 230]);
    message.remove();
    env.touch(to(env, message), 'touchend', 230);
    assert.deepEqual(env.shown(), { sheet: 'open', scrim: 'open' }, 'released past half the width');
    assert.equal(env.state.open, true);
    env.dispose();
  });

  test(`a drag-close whose touched row re-renders away goes back open when the cancel reaches ${route}`, () => {
    const env = setup(true);
    const row = env.doc.getElementById('row')!;
    env.dragThrough(row, 250, [200, 150]);
    row.remove();
    env.touch(to(env, row), 'touchcancel', 150);
    assert.deepEqual(env.shown(), { sheet: 'open', scrim: 'open' }, 'a cancelled drag returns to where it started');
    assert.equal(env.state.open, true);
    env.dispose();
  });
}

test('after a detach, WebKit sends the rest of the drag to the document element: the sheet follows and settles', () => {
  const env = setup(false);
  const message = env.doc.getElementById('message')!;
  env.dragThrough(message, 5, [80]);
  message.remove();
  const root = env.doc.documentElement;
  env.touch(root, 'touchmove', 155);
  assert.deepEqual(env.shown(), { sheet: 'midway', scrim: 'midway' }, 'the sheet still follows the finger');
  env.touch(root, 'touchend', 155);
  assert.deepEqual(env.shown(), { sheet: 'closed', scrim: 'closed' }, 'a slow release at half the width closes');
  env.dispose();
});

test('a page hidden mid-drag with no touch end puts the sheet back at rest', () => {
  const env = setup(false);
  const message = env.doc.getElementById('message')!;
  env.dragThrough(message, 5, [80, 155]);
  assert.deepEqual(env.shown(), { sheet: 'midway', scrim: 'midway' });
  Object.defineProperty(env.doc, 'visibilityState', { value: 'hidden', configurable: true });
  env.doc.dispatchEvent(new env.doc.defaultView!.Event('visibilitychange'));
  assert.deepEqual(env.shown(), { sheet: 'closed', scrim: 'closed' });
  assert.equal(env.state.open, false);
  env.dispose();
});
