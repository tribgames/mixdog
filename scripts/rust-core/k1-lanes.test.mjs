import assert from 'node:assert/strict';
import test from 'node:test';

import { LANES } from './k1-lanes.mjs';

// The pure parts of the lane runner. Whether a lane filter still selects a test is decided from the compiled test list, not
// here: scripts/ci/check-lane-filters.mjs, run by release-gate.yml `core-tests` over the archive core-build makes.

test('every lane names a package and a list of filters, and a filter is a plain substring (no pattern characters)', () => {
  for (const [name, lane] of Object.entries(LANES)) {
    assert.match(lane.pkg, /^mixdog-[a-z-]+$/, name);
    assert.ok(Array.isArray(lane.filters), name);
    assert.equal(typeof lane.replaces, 'string', name);
    for (const filter of lane.filters) assert.match(filter, /^[A-Za-z0-9_:]+$/, `${name}: ${filter}`);
  }
});
