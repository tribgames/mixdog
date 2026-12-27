// Explorer name grammar regression cover: the rules the pane's rename and "New
// file/folder" paths depend on. Every case pins the PLATFORM flag
// explicitly so the suite reads the same on Windows and on CI Linux.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { isValidExplorerBasename, validateExplorerName } from './explorer-logic.ts';

test('basename validity follows the platform rule set', () => {
  assert.equal(isValidExplorerBasename('report.txt', true), true);
  assert.equal(isValidExplorerBasename('a:b', true), false);
  assert.equal(isValidExplorerBasename('a:b', false), true);
  assert.equal(isValidExplorerBasename('CON', true), false);
  assert.equal(isValidExplorerBasename('CON', false), true);
  assert.equal(isValidExplorerBasename('trailing.', true), false);
  assert.equal(isValidExplorerBasename(' padded ', true), false);
  assert.equal(isValidExplorerBasename('..', true), false);
  assert.equal(isValidExplorerBasename('x'.repeat(256), true), false);
  assert.equal(isValidExplorerBasename('', true), false);
});

test('name validation reports one Explorer failure per rule', () => {
  const siblings = ['report.txt', 'notes'];
  assert.equal(validateExplorerName({ name: 'fresh.txt', siblings, windows: true }), null);
  assert.equal(validateExplorerName({ name: '   ', siblings, windows: true })?.severity, 'error');
  assert.match(
    validateExplorerName({ name: '/rooted', siblings, windows: true })?.content ?? '',
    /cannot start with a slash/
  );
  assert.match(
    validateExplorerName({ name: 'a/b', siblings, windows: true })?.content ?? '',
    /must not contain path separators/
  );
  assert.match(validateExplorerName({ name: 'what?.txt', siblings, windows: true })?.content ?? '', /is not valid/);
});

test('duplicate names are refused case-insensitively unless renaming itself', () => {
  const siblings = ['report.txt', 'notes'];
  assert.match(validateExplorerName({ name: 'REPORT.TXT', siblings, windows: true })?.content ?? '', /already exists/);
  assert.equal(
    validateExplorerName({
      name: 'REPORT.TXT',
      originalName: 'report.txt',
      siblings,
      windows: true,
    }),
    null
  );
});
