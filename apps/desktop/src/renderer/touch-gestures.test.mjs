import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';
import { installTouchGestures } from './touch-gestures.ts';

const LONG_PRESS_MS = 20;

/** A session-like row: its trailing action rests hidden at x 180-200. */
function setup() {
  const dom = new JSDOM('<div id="row"><span id="title">Title</span><button id="action">Archive</button></div>');
  const win = dom.window;
  const doc = win.document;
  const row = doc.getElementById('row');
  const title = doc.getElementById('title');
  const action = doc.getElementById('action');
  action.getBoundingClientRect = () => ({ left: 180, right: 200, top: 0, bottom: 20, width: 20, height: 20 });
  const log = [];
  row.addEventListener('click', (event) => log.push(`row-click:${event.target.id}`));
  action.addEventListener('click', () => log.push('action-click'));
  row.addEventListener('contextmenu', (event) => {
    event.preventDefault();
    log.push(`menu:${event.clientX},${event.clientY}`);
  });
  const dispose = installTouchGestures(win, LONG_PRESS_MS);
  return { win, doc, row, title, action, log, dispose };
}

function pointer(win, target, type, { x = 190, y = 10, pointerType = 'touch', id = 1, isPrimary = true } = {}) {
  const Ctor = win.PointerEvent ?? win.MouseEvent;
  const event = new Ctor(type, {
    bubbles: true,
    cancelable: true,
    clientX: x,
    clientY: y,
    pointerId: id,
    pointerType,
    isPrimary,
  });
  for (const [key, value] of Object.entries({ pointerType, pointerId: id, isPrimary })) {
    if (event[key] !== value) Object.defineProperty(event, key, { value });
  }
  target.dispatchEvent(event);
  return event;
}

function mouse(win, target, type, init = {}) {
  const event = new win.MouseEvent(type, { bubbles: true, cancelable: true, clientX: 190, clientY: 10, ...init });
  target.dispatchEvent(event);
  return event;
}

test('a tap that began on the row is not taken by a control revealed during it', () => {
  const { win, row, action, log, dispose } = setup();
  // Pressed while hidden: the press lands on the row itself.
  pointer(win, row, 'pointerdown');
  pointer(win, row, 'pointerup');
  // :hover revealed the action, and the click hit-test now finds it.
  const click = mouse(win, action, 'click');
  assert.equal(click.defaultPrevented, true);
  assert.deepEqual(log, ['row-click:row']);
  dispose();
});
