import assert from 'node:assert/strict';
import test from 'node:test';

import { quietProgressLabel, quietProgressParts } from '../../src/rows/quiet-progress.mjs';

test('the quiet cue escalates only at the watchdog warn point', () => {
  const since = 1_000;
  const quiet = { since, wait: 'tool', tool: 'shell' };
  const warnMs = 300_000;
  const early = quietProgressParts(quiet, since + 180_000, warnMs);
  assert.equal(early.minutes, 3);
  assert.equal(early.escalated, false);
  assert.equal(quietProgressLabel(early), 'quiet for 3m · running shell');
  const late = quietProgressParts(quiet, since + warnMs, warnMs);
  assert.equal(late.escalated, true);
  assert.equal(quietProgressParts(null, since, warnMs), null);
  assert.equal(
    quietProgressLabel(quietProgressParts({ since, wait: 'provider' }, since + 125_000)),
    'quiet for 2m · waiting on provider'
  );
});
