import assert from 'node:assert/strict';
import test from 'node:test';

import { shiftReadingAnchors } from './transcript-list-geometry.ts';

test('shiftReadingAnchors advances held and sibling inner.documentTop by shifts above their row', () => {
  const held = { index: 5, documentEdge: 1000, edge: 'top', inner: { documentTop: 1180 } };
  const sibling = { index: 6, documentEdge: 1500, edge: 'top', inner: { documentTop: 1540 } };
  const bottomAnchored = { index: 4, documentEdge: 950, edge: 'bottom', inner: { documentTop: 800 } };

  shiftReadingAnchors(
    [held, sibling, bottomAnchored],
    [
      { index: 2, delta: -240 },
      { index: 4, delta: 40 },
    ],
    held
  );

  assert.equal(held.documentEdge, 1000, 'held edge is updated by motion caller itself');
  assert.equal(held.inner.documentTop, 980, 'held inner moves with rows above it (-240 + 40)');
  assert.equal(sibling.documentEdge, 1300, 'sibling edge moves with rows above it');
  assert.equal(sibling.inner.documentTop, 1340, 'sibling inner moves with rows above it');
  assert.equal(bottomAnchored.documentEdge, 750, 'bottom edge moves with rows above and its own row (-240 + 40)');
  assert.equal(bottomAnchored.inner.documentTop, 560, 'bottom-anchored inner moves only with rows strictly above (-240)');
});
