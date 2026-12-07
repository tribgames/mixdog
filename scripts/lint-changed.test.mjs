import assert from 'node:assert/strict';
import test from 'node:test';
import { chunkPaths, listChangedFiles, runLintChanged } from './lint-changed.mjs';

test('listChangedFiles combines HEAD diff and untracked files, deduplicating and skipping missing paths', () => {
  const calls = [];
  const runGit = (_cmd, args) => {
    calls.push(args);
    if (args[0] === 'diff') return Buffer.from('a.mjs\0deleted.mjs\0shared.mjs\0');
    if (args[0] === 'ls-files') return Buffer.from('shared.mjs\0new file.mjs\0');
    throw new Error(`unexpected git args: ${args.join(' ')}`);
  };
  const existing = new Set(['a.mjs', 'shared.mjs', 'new file.mjs']);
  const files = listChangedFiles('/repo', { runGit, isFile: (rel) => existing.has(rel) });
  assert.deepEqual(files, ['a.mjs', 'shared.mjs', 'new file.mjs']);
  assert.equal(calls.length, 2);
});

test('chunkPaths splits large lists to stay within command-line length limits', () => {
  const batches = chunkPaths(['aaaa.mjs', 'bbbb.mjs', 'cccc.mjs'], 22);
  assert.deepEqual(batches, [['aaaa.mjs', 'bbbb.mjs'], ['cccc.mjs']]);
  assert.deepEqual(chunkPaths([]), []);
});

test('runLintChanged exits 0 on empty list and passes --no-errors-on-unmatched across batches', () => {
  let called = false;
  assert.equal(
    runLintChanged({
      files: [],
      biomeBin: '/biome',
      runBiome: () => {
        called = true;
        return 1;
      },
      log: () => {},
    }),
    0
  );
  assert.equal(called, false);

  const runs = [];
  const code = runLintChanged({
    argv: ['--max-diagnostics=10'],
    files: ['a.mjs', 'b.mjs', 'c.mjs'],
    biomeBin: '/biome',
    maxBatchChars: 16,
    runBiome: (_bin, args) => {
      runs.push(args);
      return runs.length === 1 ? 1 : 0;
    },
    log: () => {},
  });
  assert.equal(code, 1);
  assert.deepEqual(runs, [
    ['lint', '--no-errors-on-unmatched', '--max-diagnostics=10', 'a.mjs', 'b.mjs'],
    ['lint', '--no-errors-on-unmatched', '--max-diagnostics=10', 'c.mjs'],
  ]);
});
