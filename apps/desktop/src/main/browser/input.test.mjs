import assert from 'node:assert/strict';
import test from 'node:test';

import { assertBrowserKeyDoesNotAccessClipboard, createBrowserInputDriver } from './input.ts';

test('browser CDP pointer input keeps CSS coordinates independent of WebContents zoom', async () => {
  const calls = [];
  const guest = { getZoomFactor: () => 0.75 };
  const driver = createBrowserInputDriver(async (_guest, method, params) => {
    calls.push({ method, params });
    return 'completed';
  });

  await driver.clickAt(guest, 440.4, 310.6);
  await driver.hoverAt(guest, 500.2, 320.8);
  await driver.dragAt(guest, { x: 300, y: 200 }, { x: 700, y: 220 });
  await driver.tapAt(guest, { x: 440, y: 311 });
  await driver.swipeAt(guest, { x: 100, y: 120 }, { x: 350, y: 125 });
  await driver.scrollAt(guest, { x: 600, y: 400 }, 120, 180);

  assert.deepEqual(
    calls.slice(0, 3).map(({ params }) => [params.x, params.y]),
    [
      [440, 311],
      [440, 311],
      [440, 311],
    ]
  );
  assert.deepEqual([calls[3].params.x, calls[3].params.y], [500, 321]);
  const dragCalls = calls.filter(({ method, params }) => method === 'Input.dispatchMouseEvent' && params.buttons === 1);
  assert.deepEqual([dragCalls.at(-1).params.x, dragCalls.at(-1).params.y], [700, 220]);
  const touchStarts = calls.filter(
    ({ method, params }) => method === 'Input.dispatchTouchEvent' && params.type === 'touchStart'
  );
  // Touch lands at the CSS point a click would: CDP reads both in CSS pixels,
  // so a zoomed page must not rescale a touch the mouse path leaves alone.
  assert.deepEqual(
    touchStarts.map(({ params }) => [params.touchPoints[0].x, params.touchPoints[0].y]),
    [
      [440, 311],
      [100, 120],
    ]
  );
  const touchMoves = calls.filter(
    ({ method, params }) => method === 'Input.dispatchTouchEvent' && params.type === 'touchMove'
  );
  assert.deepEqual(
    [
      touchMoves[0].params.touchPoints[0].x,
      touchMoves[0].params.touchPoints[0].y,
      touchMoves.at(-1).params.touchPoints[0].x,
      touchMoves.at(-1).params.touchPoints[0].y,
    ],
    [100, 120, 350, 125]
  );
  const wheel = calls.find(({ params }) => params.type === 'mouseWheel');
  assert.deepEqual([wheel.params.x, wheel.params.y, wheel.params.deltaX, wheel.params.deltaY], [600, 400, 120, 180]);
});

test('typing sends one key event per character, so keydown-driven widgets react', async () => {
  const calls = [];
  const driver = createBrowserInputDriver(async (_guest, method, params) => {
    calls.push({ method, ...params });
    return 'completed';
  });

  await driver.typeText({}, 'Hi.한');

  assert.deepEqual(
    calls.map((call) => [call.method, call.type ?? null, call.key ?? null, call.code ?? null, call.text ?? null]),
    [
      ['Input.dispatchKeyEvent', 'keyDown', 'H', 'KeyH', 'H'],
      ['Input.dispatchKeyEvent', 'keyUp', 'H', 'KeyH', null],
      ['Input.dispatchKeyEvent', 'keyDown', 'i', 'KeyI', 'i'],
      ['Input.dispatchKeyEvent', 'keyUp', 'i', 'KeyI', null],
      ['Input.dispatchKeyEvent', 'keyDown', '.', 'Period', '.'],
      ['Input.dispatchKeyEvent', 'keyUp', '.', 'Period', null],
      // No physical key produces it, so the character is inserted instead.
      ['Input.insertText', null, null, null, '한'],
    ]
  );
  assert.equal(calls[0].modifiers, 8, 'an uppercase letter is Shift plus its key');
  assert.equal(calls[2].modifiers, 0);
});

test('a drop check runs before the payload is announced and again right before the drop; a late refusal cancels', async () => {
  const calls = [];
  const driver = createBrowserInputDriver(async (_guest, _method, params) => {
    calls.push(params.type);
    return 'completed';
  });
  let checks = 0;
  await driver.dropFilesAt({}, { x: 1, y: 1 }, ['C:\\tmp\\a.pdf'], undefined, async () => {
    checks++;
    calls.push('check');
  });
  assert.deepEqual(calls, ['check', 'dragEnter', 'dragOver', 'check', 'drop']);
  assert.equal(checks, 2);

  calls.length = 0;
  let seen = 0;
  await assert.rejects(
    driver.dropFilesAt({}, { x: 1, y: 1 }, ['C:\\tmp\\a.pdf'], undefined, async () => {
      // The page's dragover handler swapped an overlay in at the point.
      if (++seen === 2) throw new Error('upload target changed');
    }),
    /upload target changed/
  );
  assert.deepEqual(calls, ['dragEnter', 'dragOver', 'dragCancel'], 'never dropped, the drag session ended');

  calls.length = 0;
  await assert.rejects(
    driver.dropFilesAt({}, { x: 1, y: 1 }, ['C:\\tmp\\a.pdf'], undefined, async () => {
      throw new Error('upload target changed');
    }),
    /upload target changed/
  );
  assert.deepEqual(calls, [], 'a target refused up front sees no drag at all');
});

test('Browser Use keyboard input cannot read or overwrite the system clipboard', () => {
  assert.doesNotThrow(() => assertBrowserKeyDoesNotAccessClipboard('Control+A'));
  assert.throws(() => assertBrowserKeyDoesNotAccessClipboard('Control+V'), /cannot access the system clipboard/);
  assert.throws(() => assertBrowserKeyDoesNotAccessClipboard('Command+C'), /cannot access the system clipboard/);
  assert.throws(() => assertBrowserKeyDoesNotAccessClipboard('Shift+Insert'), /cannot access the system clipboard/);
});

test('agent copy shortcuts are rejected before any input is dispatched', async () => {
  const driver = createBrowserInputDriver(async () => assert.fail('agent clipboard input must not dispatch'));
  for (const key of ['Control+c', 'Control+C', 'Meta+c', 'Meta+C']) {
    await assert.rejects(driver.pressKey({}, key), /cannot access the system clipboard/);
  }
});
