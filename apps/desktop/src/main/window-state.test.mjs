import assert from 'node:assert/strict';
import test from 'node:test';

import { clampBoundsToWorkArea } from './window-state.ts';

const workArea = { x: 0, y: 0, width: 1280, height: 760 };

test('saved bounds are moved inside the work area', () => {
  const clamped = clampBoundsToWorkArea({ x: 900, y: 500, width: 1200, height: 800 }, workArea);
  assert.deepEqual(clamped, { width: 1200, height: 760, x: 80, y: 0 });
});
