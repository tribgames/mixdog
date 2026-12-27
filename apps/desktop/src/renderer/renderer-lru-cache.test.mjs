import assert from 'node:assert/strict';
import test from 'node:test';
import { RendererLruCache } from './renderer-lru-cache.ts';

test('weighted LRU enforces count, replacement accounting and oversized bypass', () => {
  const cache = new RendererLruCache({
    name: 'test-lru',
    maxEntries: 2,
    maxChars: 8,
    measure: (value) => value.length,
  });
  try {
    cache.set('a', 'aa');
    cache.set('b', 'bb');
    cache.get('a');
    cache.set('c', 'cc');
    assert.equal(cache.get('b'), undefined);
    cache.set('a', 'aaaa');
    assert.equal(cache.chars(), 6);
    cache.set('a', 'x'.repeat(9));
    assert.equal(cache.get('a'), undefined);
    assert.equal(cache.chars(), 2);
    cache.delete('c');
    assert.equal(cache.chars(), 0);
  } finally {
    cache.dispose();
  }
});
