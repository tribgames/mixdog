import assert from 'node:assert/strict';
import test from 'node:test';
import { browserFramePixels } from './frame-pixels.ts';

// Measured on Electron 41 (Windows, --force-device-scale-factor): paint
// images, shared textures and capturePage all matched these sizes exactly.
const owner = (bounds, content) => ({
  getBounds: () => ({ x: 0, y: 0, ...bounds }),
  getContentBounds: () => ({ x: 0, y: 0, ...content }),
});
const screen = (primary, matching = primary) => ({
  getPrimaryDisplay: () => ({ scaleFactor: primary }),
  getDisplayMatching: () => ({ scaleFactor: matching }),
});

test('offscreen pages composite at their outer bounds scaled by the primary display, rounded up', () => {
  for (const [scale, bounds, content, expected] of [
    [1, { width: 1280, height: 720 }, { width: 1280, height: 720 }, { width: 1280, height: 720 }],
    [1.25, { width: 1281, height: 721 }, { width: 1280, height: 720 }, { width: 1602, height: 902 }],
    [1.25, { width: 1004, height: 777 }, { width: 1004, height: 777 }, { width: 1255, height: 972 }],
    [1.5, { width: 640, height: 481 }, { width: 640, height: 480 }, { width: 960, height: 722 }],
    [1.75, { width: 1281, height: 722 }, { width: 1279, height: 721 }, { width: 2242, height: 1264 }],
    [2, { width: 1003, height: 777 }, { width: 1002, height: 777 }, { width: 2006, height: 1554 }],
  ]) {
    assert.deepEqual(browserFramePixels(owner(bounds, content), true, true, screen(scale, 1)), expected);
  }
});
