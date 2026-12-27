import assert from 'node:assert/strict';
import test from 'node:test';

const paths = (count, prefix = 'src/f') => Array.from({ length: count }, (_, index) => `${prefix}${index}.ts`);

// ── The whole-session diff parse yields to input ────────────────────────

/** A file's patch of `lines` changed lines (about 20 characters each). */
const bigPatchFor = (path, lines = 100) =>
  `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1,${lines} +1,${lines} @@\n${Array.from(
    { length: lines },
    (_, index) => `-old line ${index}\n+new line ${index}`
  ).join('\n')}\n`;
const bigResult = (count, lines) => ({
  supported: true,
  authoritative: true,
  complete: true,
  files: paths(count).map((path) => ({ path, status: 'M', additions: lines, deletions: lines })),
  patch: paths(count)
    .map((path) => bigPatchFor(path, lines))
    .join(''),
});

test('parse: a whole-session diff is parsed in steps that let other tasks run between files', async () => {
  const model = await import('./session-diff-model.ts');
  assert.equal(typeof model.parseSessionDiff, 'function', 'an incremental parse exists');
  const count = 400;
  const result = bigResult(count, 50);
  let turns = 0;
  let parsing = true;
  const tick = () => {
    if (!parsing) return;
    turns += 1;
    setImmediate(tick);
  };
  setImmediate(tick);
  const parsed = await model.parseSessionDiff(result);
  parsing = false;
  assert.equal(parsed.rows.length, count);
  assert.equal(parsed.rows[count - 1].parts.length, 1);
  // About 1 MB of patch, in tasks of 64K characters of work.
  assert.ok(turns >= 10, `the event loop turned ${turns} times during the parse`);
});
