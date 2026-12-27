import test from 'node:test';
import assert from 'node:assert/strict';
import { textNodes } from './portable-xml.mjs';

test('text nodes preserve source spans, attributes, escaping, and empty runs', () => {
  const first = '<w:t xml:space="preserve"> A&amp;B </w:t>';
  const empty = '<w:t></w:t>';
  const xml = `${first}<w:br/>${empty}`;
  assert.deepEqual(textNodes(xml, 'w:t'), [
    { start: 0, end: first.length, attrs: ' xml:space="preserve"', text: ' A&B ' },
    { start: first.length + 7, end: xml.length, attrs: '', text: '' },
  ]);
  assert.deepEqual(textNodes('<w:t/>', 'w:t'), []);
});
