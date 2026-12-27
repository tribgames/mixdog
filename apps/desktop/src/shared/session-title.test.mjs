import assert from 'node:assert/strict';
import test from 'node:test';
import { generatedSessionTitle, sessionTitleNormalizationStats } from './session-title.mjs';

test('a second catalog build over a few thousand sessions cleans no title again', () => {
  const previews = Array.from(
    { length: 3000 },
    (_, i) => `session ${i} preview ${Math.random()} with some words in it`
  );
  const build = () => previews.map((preview) => generatedSessionTitle(preview, ''));
  sessionTitleNormalizationStats.cleaned = 0;
  const first = build();
  const cleanedOnce = sessionTitleNormalizationStats.cleaned;
  assert.ok(cleanedOnce >= previews.length);
  assert.deepEqual(build(), first);
  assert.equal(sessionTitleNormalizationStats.cleaned, cleanedOnce);
});
