import assert from 'node:assert/strict';
import { join, resolve } from 'node:path';
import test from 'node:test';

import { feedFilePath } from './dev-update-feed.mjs';

test('the dev feed serves only files inside its root, not a sibling that shares the prefix', () => {
  const root = resolve('feed-root', 'dist');
  assert.equal(feedFilePath(root, '/latest.yml'), join(root, 'latest.yml'));
  assert.equal(feedFilePath(root, '/nested/app.blockmap'), join(root, 'nested', 'app.blockmap'));
  assert.equal(feedFilePath(root, '/../dist2/secret.txt'), null);
  assert.equal(feedFilePath(root, '/..%2Fdist2%2Fsecret.txt'), null);
  assert.equal(feedFilePath(root, '/../../outside.txt'), null);
  assert.equal(feedFilePath(root, '/%E0%A4%A'), null);
});
