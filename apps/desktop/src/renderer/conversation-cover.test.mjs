import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html data-mixdog-mobile-tabs><body></body></html>',
  jsdom: { pretendToBeVisual: true },
  expose: ['HTMLElement', 'navigator'],
});
const { coverConversation } = await import('./conversation-cover.ts');
const FRAME_MS = 16;
const covered = () => document.documentElement.hasAttribute('data-mixdog-conversation-covered');

/** One clock for `Date`, `performance.now`, timers and test-dom's animation frames. */
function installClock(t) {
  let now = 10_000;
  t.mock.method(performance, 'now', () => now);
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'] });
  return async (ms) => {
    for (let at = 0; at < ms; at += 1) {
      now += 1;
      await act(async () => t.mock.timers.tick(1));
    }
  };
}

/** An opaque sheet over the whole screen, whose own animations are the ones `moving` holds. */
function sheet(t) {
  const element = document.createElement('div');
  element.style.background = 'rgb(17, 17, 19)';
  element.getBoundingClientRect = () => new window.DOMRect(0, 0, window.innerWidth, window.innerHeight);
  document.body.append(element);
  t.after(() => element.remove());
  const moving = new Set();
  element.getAnimations = () => [...moving];
  return {
    element,
    /** An entrance running on the sheet; the returned call ends it. */
    slide() {
      let end;
      const animation = { playState: 'running', finished: new Promise((resolve) => (end = resolve)) };
      moving.add(animation);
      return async () => {
        moving.delete(animation);
        await act(async () => end());
      };
    },
  };
}

test('the conversation stays covered until the last of two sheets goes', async (t) => {
  const advance = installClock(t);
  const under = coverConversation(sheet(t).element);
  const over = coverConversation(sheet(t).element);
  await advance(FRAME_MS);
  under();
  assert.equal(covered(), true);
  over();
  assert.equal(covered(), false);
});
