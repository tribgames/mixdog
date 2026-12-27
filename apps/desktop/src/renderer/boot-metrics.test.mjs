import assert from 'node:assert/strict';
import test from 'node:test';

import {
  _resetBootMetricsForTest,
  createBootSurfaceBarrier,
  holdBootSurface,
  reportBootSurfaceStage,
} from './boot-metrics.ts';

test('a held surface whose key is superseded before it paints stops blocking the boot cover', async () => {
  _resetBootMetricsForTest();
  const barrier = createBootSurfaceBarrier();
  // A restored session's controls first render without a route, then re-key.
  const releaseBlank = holdBootSurface('model-controls', 'none:none');
  reportBootSurfaceStage('model-controls', 'none:none', 'data');
  await Promise.resolve();
  assert.equal(barrier.getSnapshot().pending, 1);

  const releaseRoute = holdBootSurface('model-controls', 'provider:model');
  releaseBlank();
  await Promise.resolve();
  // Only the live route's controls are still awaited.
  assert.equal(barrier.getSnapshot().pending, 1);
  reportBootSurfaceStage('model-controls', 'provider:model', 'paint');
  assert.equal(barrier.getSnapshot().pending, 0);
  releaseRoute();
  barrier.dispose();
});
