import assert from 'node:assert/strict';
import test from 'node:test';

import { lockScreenGeometry, mapScreenPointer } from './screen-geometry.ts';

const display = (over = {}) => ({
  screenId: '1',
  label: 'Primary',
  primary: true,
  scaleFactor: 1,
  bounds: { x: 0, y: 0, width: 1920, height: 1080 },
  physical: { x: 0, y: 0, width: 1920, height: 1080 },
  ...over,
});

test('pointer mapping uses physical pixels on a DPI-scaled display', () => {
  // 150% display: 1920x1080 DIP → 2880x1620 physical, video locked to physical.
  const { mapping } = lockScreenGeometry(
    display({ scaleFactor: 1.5, physical: { x: 0, y: 0, width: 2880, height: 1620 } }),
    1
  );
  assert.deepEqual(mapScreenPointer(mapping, 0, 0), { x: 0, y: 0 });
  // Video centre lands on the physical centre pixel.
  assert.deepEqual(mapScreenPointer(mapping, 1440, 810), { x: 1440, y: 810 });
  // Far edge clamps to the last physical pixel, never one past it.
  assert.deepEqual(mapScreenPointer(mapping, 2880, 1620), { x: 2879, y: 1619 });
  assert.equal(mapScreenPointer(mapping, -1, 0), null);
  assert.equal(mapScreenPointer(mapping, 0, 2000), null);
});

test('pointer mapping offsets a secondary monitor left of the primary', () => {
  // A monitor at x = -1920 (to the left): video x 0 → desktop x -1920.
  const { mapping } = lockScreenGeometry(
    display({ screenId: '2', primary: false, physical: { x: -1920, y: 0, width: 1920, height: 1080 } }),
    4
  );
  assert.deepEqual(mapScreenPointer(mapping, 0, 0), { x: -1920, y: 0 });
  assert.deepEqual(mapScreenPointer(mapping, 960, 540), { x: -960, y: 540 });
});
