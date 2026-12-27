import test from 'node:test';
import assert from 'node:assert/strict';

import remarkMath from 'remark-math';
import remarkParse from 'remark-parse';
import { unified } from 'unified';

import { markdownBlockStarts } from './streaming-markdown';

// The renderer's block structure: display math is a block (markdown-ast).
const parser = unified().use(remarkParse).use(remarkMath);

function remarkBlockStarts(text) {
  return parser
    .parse(text)
    .children.map((child) => Number(child.position?.start.offset))
    .filter((offset) => Number.isFinite(offset) && offset >= 0);
}

test('block starts match remark-parse on generated markdown', () => {
  const fragments = [
    '',
    '',
    'text',
    '  indented text',
    '- item',
    '* item',
    '+ item',
    '-',
    '- ',
    '1. one',
    '2. two',
    '1) paren',
    '01. zero',
    '  - nested',
    '    - deep',
    '> quote',
    '> > nested',
    '>',
    '> - q item',
    '>     qcode',
    '# head',
    '#nohead',
    '```',
    '```js',
    '``` `x`',
    '~~~',
    '    code',
    '\tcode',
    '\t- tab',
    '***',
    '---',
    '===',
    '- - -',
    '<div>',
    '</div>',
    '<!-- c',
    '-->',
    '<x>',
    '<a href="x">',
    '<a href=/x>',
    '<script>',
    '</script>',
    '<?php',
    '[a]: /u',
    '[b]: <u> "t"',
    '[c]:',
    '  /dest',
    '"title"',
    '[link](x) y',
    '| a | b |',
    '|---|---|',
    '$$',
    'x^2',
    '1.',
    '*',
    '> ```',
    '- ```',
    '  code in item',
    '      code in item',
  ];
  let seed = 20260925;
  const random = (limit) => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) % limit;
  };
  for (let sample = 0; sample < 3000; sample += 1) {
    const lines = Array.from({ length: 1 + random(14) }, () => fragments[random(fragments.length)]);
    const text = lines.join(random(8) ? '\n' : '\r\n') + (random(3) ? '' : '\n');
    assert.deepEqual(markdownBlockStarts(text), remarkBlockStarts(text), JSON.stringify(text));
  }
});
