import assert from 'node:assert/strict';
import test from 'node:test';

import { initialView, pictureContains, pictureToStage, stageToPicture, zoomView } from './remote-viewport.ts';

// A landscape PC on a portrait phone.
const pc = { picture: { width: 1920, height: 1080 }, stage: { width: 390, height: 700 } };
const near = (actual, expected, message) =>
  assert.ok(Math.abs(actual - expected) < 1e-9, `${message}: ${actual} ≠ ${expected}`);

test('zoom keeps the picture point under the pivot, and the mapping round-trips', () => {
  const view = initialView(pc);
  const pivot = { x: 200, y: 300 };
  const under = stageToPicture(view, pivot);
  const zoomed = zoomView(view, pc, 2, pivot);
  const after = stageToPicture(zoomed, pivot);
  near(after.x, under.x, 'x stays');
  near(after.y, under.y, 'y stays');
  const back = pictureToStage(zoomed, after);
  near(back.x, pivot.x, 'round trip x');
  near(back.y, pivot.y, 'round trip y');
  assert.equal(pictureContains(pc, under), true);
  assert.equal(pictureContains(pc, { x: -1, y: 10 }), false);
  assert.equal(pictureContains(pc, { x: 1920, y: 10 }), false);
});
