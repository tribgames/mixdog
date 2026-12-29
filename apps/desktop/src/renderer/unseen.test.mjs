import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, { html: '<!doctype html><main id="root"></main>', jsdom: { url: 'https://mixdog.test/' } });
const { useSeen, useViewKept } = await import('./unseen.ts');
const { useUnseenMediaRest } = await import('./media-resume.ts');

test('a window out of sight for a moment pauses a player at once and keeps its source; one that stays away lets it go', async (t) => {
  let state = 'visible';
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => state });
  t.after(() => delete document.visibilityState);
  const calls = [];
  Object.assign(window.HTMLMediaElement.prototype, {
    pause: () => calls.push('pause'),
    load: () => calls.push('load'),
  });
  let paused = false;
  Object.defineProperty(window.HTMLMediaElement.prototype, 'paused', { configurable: true, get: () => paused });
  t.mock.timers.enable({ apis: ['setTimeout'] });
  function Player({ shown }) {
    const node = React.useRef(null);
    const kept = useViewKept(shown, node);
    useUnseenMediaRest(node, useSeen(shown, node), kept);
    return React.createElement('video', { ref: node, src: kept ? 'clip.mp4' : undefined });
  }
  const root = createRoot(document.getElementById('root'));
  t.after(() => act(async () => root.unmount()));
  const render = (shown) => act(async () => root.render(React.createElement(Player, { shown })));
  const window_ = (next) =>
    act(async () => {
      state = next;
      document.dispatchEvent(new window.Event('visibilitychange'));
    });
  const source = () => document.querySelector('video').getAttribute('src');
  await render(true);

  await window_('hidden');
  assert.deepEqual([calls.splice(0), source()], [['pause'], 'clip.mp4']);
  document.querySelector('video').dispatchEvent(new window.Event('play'));
  assert.deepEqual(calls.splice(0), ['pause'], 'a play key does not start it unseen');
  await act(async () => t.mock.timers.tick(60_000));
  await window_('visible');
  assert.deepEqual([calls, source()], [[], 'clip.mp4'], 'nothing is fetched again');

  paused = true;
  await window_('hidden');
  await act(async () => t.mock.timers.tick(5 * 60_000));
  assert.deepEqual([calls.splice(0), source()], [['load'], null]);
  await window_('visible');
  assert.equal(source(), 'clip.mp4');

  await render(false);
  assert.deepEqual([calls.splice(0), source()], [['load'], null], 'another tab in its place takes it at once');

  await render(true);
  paused = false;
  const inPicture = (node, type) =>
    act(async () => {
      Object.defineProperty(document, 'pictureInPictureElement', { configurable: true, value: node });
      document.querySelector('video').dispatchEvent(new window.Event(type, { bubbles: true }));
    });
  t.after(() => delete document.pictureInPictureElement);
  await inPicture(document.querySelector('video'), 'enterpictureinpicture');
  await render(false);
  await window_('hidden');
  await act(async () => t.mock.timers.tick(60 * 60_000));
  assert.deepEqual([calls, source()], [[], 'clip.mp4'], 'watched in picture-in-picture, it is seen');
  await inPicture(null, 'leavepictureinpicture');
  assert.deepEqual([calls, source()], [['pause', 'load'], null]);
});
