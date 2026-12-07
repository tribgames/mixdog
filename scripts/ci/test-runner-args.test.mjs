import assert from 'node:assert/strict';
import test from 'node:test';

import { parseArgs, selectTestFiles } from '../test.mjs';

test('--expose-gc reaches the test processes, beside the other forwarded flags', () => {
  assert.deepEqual(parseArgs(['--expose-gc', '--test-shard=1/3']).nodeArgs, ['--expose-gc', '--test-shard=1/3']);
  assert.deepEqual(parseArgs([]).nodeArgs, []);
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
