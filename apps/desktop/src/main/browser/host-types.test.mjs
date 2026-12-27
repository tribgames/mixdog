import assert from 'node:assert/strict';
import { test } from 'node:test';

import * as hostTypes from './host-types.ts';

test('the partition that holds the stored sign-ins keeps its name; command values are normalized and clamped', () => {
  assert.equal(hostTypes.BROWSER_PARTITION, 'persist:mixdog-browser');
  assert.equal(hostTypes.boundedInteger(undefined, 5, 1, 9), 5);
  assert.equal(hostTypes.boundedInteger(99, 5, 1, 9), 9);
  assert.equal(hostTypes.browserCharLimit(-1, 7, 20), 7);
  assert.equal(hostTypes.normalizeBrowserAction({ action: '  Click ' }), 'click');
  assert.equal(hostTypes.snapshotTextLimit({ action: 'evaluate', maxChars: 9000 }), 2400);
});
