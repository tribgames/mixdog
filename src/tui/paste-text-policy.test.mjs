import assert from 'node:assert/strict';
import test from 'node:test';
import { shouldFoldPastedText } from './paste-text-policy.mjs';

test('a paste folds only when longer than 1000 characters', () => {
  assert.equal(shouldFoldPastedText('x'.repeat(999)), false);
  assert.equal(shouldFoldPastedText('x'.repeat(1000)), false);
  assert.equal(shouldFoldPastedText('x'.repeat(1001)), true);
});
