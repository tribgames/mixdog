import test from 'node:test';
import assert from 'node:assert/strict';

import { parseMarkdownToHast } from './markdown-ast';

function flatten(node) {
  if (node.type === 'text') return JSON.stringify(node.value);
  const tag = node.tagName ? node.tagName : '';
  const children = (node.children ?? []).map(flatten).join(',');
  return tag ? `${tag}(${children})` : children;
}

function ast(source) {
  return parseMarkdownToHast(source).children.map(flatten).join('|');
}

test('raw HTML stays literal but comments are dropped', () => {
  assert.match(ast('text <b>x</b> end'), /"<b>"/);
  assert.equal(ast('<!-- hidden -->').includes('hidden'), false);
});
