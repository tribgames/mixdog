import assert from 'node:assert/strict';
import test from 'node:test';

import { untilPublished } from './publish-npm.mjs';

// npm answered the publish of 1.5.0 with "being processed" and served the version four minutes later; the release failed on
// the one lookup made at once.
test('a publish npm has accepted is confirmed once the registry serves it', async () => {
  const answers = [false, false, true];
  let waits = 0;
  await untilPublished(
    async () => answers.shift(),
    async () => {
      waits += 1;
    }
  );
  assert.equal(waits, 2);
  assert.deepEqual(answers, []);
});

test('a version served with other bytes ends the wait as an error', async () => {
  await assert.rejects(
    untilPublished(
      async () => {
        throw new Error('occupied');
      },
      async () => assert.fail('no wait follows the error')
    ),
    /occupied/
  );
});
