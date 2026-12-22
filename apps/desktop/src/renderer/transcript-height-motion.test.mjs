// A box easing between two heights (transcript-height-motion.tsx) goes one way from its first frame on, on a screen whose
// pixel ratio is no whole number too: a frame can come within a millisecond of the change.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installHeightMotion, MOTION_MS } from './test-support/height-motion.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const { window } = installTestDom();
const { easeHeight } = await import('./transcript-height-motion.tsx');

for (const [from, to] of [
  [280, 40],
  [40, 280],
])
  test(`from ${from}px to ${to}px, no frame stands past where it started`, (t) => {
    const ratio = Object.getOwnPropertyDescriptor(window, 'devicePixelRatio');
    Object.defineProperty(window, 'devicePixelRatio', { configurable: true, value: 2.6277 });
    const motion = installHeightMotion(window, (element) => (element.id === 'content' ? to : undefined));
    const box = document.createElement('div');
    const content = document.createElement('div');
    content.id = 'content';
    box.append(content);
    document.body.append(box);
    t.after(() => {
      box.remove();
      motion.restore();
      if (ratio) Object.defineProperty(window, 'devicePixelRatio', ratio);
      else delete window.devicePixelRatio;
    });
    easeHeight(box, content, { from });
    const heights = [from];
    motion.frame(0.4);
    heights.push(motion.heightOf(box));
    for (let elapsed = 0; elapsed <= MOTION_MS; elapsed += 8) {
      motion.frame(8);
      heights.push(motion.heightOf(box));
    }
    const way = Math.sign(to - from);
    assert.equal(heights.at(-1), to);
    assert.ok(
      heights.slice(1).every((height, at) => (height - heights[at]) * way > -0.01),
      heights.map((height) => height.toFixed(2)).join(' ')
    );
  });
