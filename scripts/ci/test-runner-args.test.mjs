import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';

import { shouldReapLeftovers } from '../lib/run-node-tests.mjs';
import { parseArgs, resolveLiteralTestFiles, selectTestFiles } from '../test.mjs';

test('--expose-gc reaches the test processes, beside the other forwarded flags', () => {
  assert.deepEqual(parseArgs(['--expose-gc', '--test-shard=1/3']).nodeArgs, ['--expose-gc', '--test-shard=1/3']);
  assert.deepEqual(parseArgs([]).nodeArgs, []);
});

test('a test name after --test-name-pattern is its value, not a file filter', () => {
  const { nodeArgs, filters } = parseArgs(['src/a.test.mjs', '--test-name-pattern', 'a case, by name']);
  assert.deepEqual(nodeArgs, ['--test-name-pattern=a case, by name']);
  assert.deepEqual(filters, ['src/a.test.mjs']);
});

test('delegating a test directory leaves the rest of the fast lane with its original owner', () => {
  const subtree = 'packages/protocol-client/test';
  const client = `${subtree}/rows/skill-mentions.test.mjs`;
  const sibling = 'packages/protocol-client/src/launch/crash-capture/daemon-exit-record.test.mjs';
  const files = [client, sibling];
  assert.deepEqual(selectTestFiles(files, parseArgs([])), files);
  assert.deepEqual(selectTestFiles(files, parseArgs(['--exclude-path', subtree])), [sibling]);
  assert.deepEqual(selectTestFiles(files, parseArgs([`${subtree}/`])), [client]);
});

test('explicit change-selection flags parse cleanly and reject invalid or combined modes', () => {
  assert.equal(parseArgs(['--changed-since', 'origin/main']).changedSince, 'origin/main');
  assert.equal(parseArgs(['--changed-since=HEAD~2..HEAD']).changedSince, 'HEAD~2..HEAD');
  assert.deepEqual(
    parseArgs(['--changed-paths', 'src/a.mjs,src/b.mjs', '--changed-paths=src/c.mjs', 'filter']).changedPaths,
    ['src/a.mjs', 'src/b.mjs', 'src/c.mjs']
  );
  assert.deepEqual(parseArgs(['--changed-paths', '@paths.txt', '--changed-paths-file', '-']).changedPathsFiles, [
    'paths.txt',
    '-',
  ]);
  assert.throws(() => parseArgs(['--changed', '--changed-since', 'HEAD~1']), /cannot combine/);
  assert.throws(() => parseArgs(['--changed', '--changed-paths', 'src/a.mjs']), /cannot combine/);
  assert.throws(() => parseArgs(['--changed-since', 'HEAD~1', '--changed-paths-file', 'p.txt']), /cannot combine/);
  assert.throws(() => parseArgs(['--changed-since']), /requires a git ref/);
  assert.throws(() => parseArgs(['--changed-since', '--list']), /requires a git ref/);
  assert.throws(() => parseArgs(['--changed-paths']), /requires a path/);
  assert.throws(() => parseArgs(['--changed-paths', '@']), /requires a file path/);
  assert.throws(() => parseArgs(['--changed-paths-file', '--list']), /requires a file path/);
});

test('shouldReapLeftovers skips snapshot only when a batch exited cleanly with an empty spawn ledger', () => {
  assert.equal(shouldReapLeftovers({ cleanExit: true, recordedCount: 0 }), false);
  assert.equal(shouldReapLeftovers({ cleanExit: true, recordedCount: 1 }), true);
  assert.equal(shouldReapLeftovers({ cleanExit: false, recordedCount: 0 }), true);
  assert.equal(shouldReapLeftovers({ cleanExit: false, recordedCount: 2 }), true);
});

test('resolveLiteralTestFiles short-circuits only existing literal paths matching lane and discovery rules', async (t) => {
  const cwd = await mkdtemp(join(tmpdir(), 'mixdog-literal-test-'));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  for (const rel of [
    'src/a.test.mjs',
    'src/b.test.mjs',
    'src/s.slow.test.mjs',
    'packages/pkg/x.test.ts',
    'scripts/rust-core/skip.test.mjs',
    'src/node_modules/skip.test.mjs',
    'top.test.mjs',
  ]) {
    const full = join(cwd, rel);
    await mkdir(dirname(full), { recursive: true });
    await writeFile(full, '');
  }

  assert.deepEqual(await resolveLiteralTestFiles(parseArgs(['src/b.test.mjs', 'src/a.test.mjs', 'src/a.test.mjs']), cwd), [
    'src/a.test.mjs',
    'src/b.test.mjs',
  ]);
  assert.deepEqual(await resolveLiteralTestFiles(parseArgs(['packages/pkg/x.test.ts', 'top.test.mjs']), cwd), [
    'packages/pkg/x.test.ts',
    'top.test.mjs',
  ]);
  assert.deepEqual(await resolveLiteralTestFiles(parseArgs(['--lane=slow', 'src/s.slow.test.mjs']), cwd), [
    'src/s.slow.test.mjs',
  ]);
  assert.equal(await resolveLiteralTestFiles(parseArgs([]), cwd), null);
  assert.equal(await resolveLiteralTestFiles(parseArgs(['src/a']), cwd), null);
  assert.equal(await resolveLiteralTestFiles(parseArgs(['src/*.test.mjs']), cwd), null);
  assert.equal(await resolveLiteralTestFiles(parseArgs(['./src/a.test.mjs']), cwd), null);
  assert.equal(await resolveLiteralTestFiles(parseArgs(['src/missing.test.mjs']), cwd), null);
  assert.equal(await resolveLiteralTestFiles(parseArgs(['src/s.slow.test.mjs']), cwd), null);
  assert.equal(await resolveLiteralTestFiles(parseArgs(['--exclude-path', 'src', 'src/a.test.mjs']), cwd), null);
  assert.equal(await resolveLiteralTestFiles(parseArgs(['--changed', 'src/a.test.mjs']), cwd), null);
  assert.equal(await resolveLiteralTestFiles(parseArgs(['scripts/rust-core/skip.test.mjs']), cwd), null);
  assert.equal(await resolveLiteralTestFiles(parseArgs(['src/node_modules/skip.test.mjs']), cwd), null);
});
