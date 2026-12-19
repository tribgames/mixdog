// A code block's content is cut into stretches of lines that render to the
// same text and highlighting as the content whole.
import assert from 'node:assert/strict';
import test from 'node:test';

import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';

import { lineStretches } from './markdown-code-lines';
import { countCharacterWork } from './test-support/character-work.mjs';

const span = (className, ...children) => React.createElement('span', { className, key: className }, ...children);
const markupOf = (children) => renderToStaticMarkup(React.createElement(React.Fragment, null, ...children));
const textOf = (markup) => markup.replace(/<[^>]*>/g, '');

test('stretches end after a line break and hold every line once', () => {
  const lines = Array.from({ length: 10 }, (_, index) => (index % 4 === 3 ? '' : `line ${index}`));
  const text = `${lines.join('\n')}\n`;
  const stretches = lineStretches(text, 4);

  assert.deepEqual(
    stretches.map((stretch) => markupOf(stretch.children)),
    ['line 0\nline 1\nline 2\n\n', 'line 4\nline 5\nline 6\n\n', 'line 8\nline 9\n']
  );
});

test('a last line still arriving is the last stretch', () => {
  assert.deepEqual(
    lineStretches('a\nb\nc', 2).map((stretch) => markupOf(stretch.children)),
    ['a\nb\n', 'c']
  );
  assert.equal(lineStretches('', 2).length, 1, 'code without text is one empty stretch');
});

test('an element a stretch ends in closes there and opens again in the next', () => {
  const children = [
    span('keyword', 'const'),
    ' a = 1;\n',
    span('comment', '/* one\n', span('doc', 'two\nthree\nfour'), '\nfive */'),
    '\nend\n',
  ];
  const stretches = lineStretches(children, 2);

  assert.deepEqual(
    stretches.map((stretch) => markupOf(stretch.children)),
    [
      '<span class="keyword">const</span> a = 1;\n<span class="comment">/* one\n</span>',
      '<span class="comment"><span class="doc">two\nthree\n</span></span>',
      '<span class="comment"><span class="doc">four</span>\nfive */</span>\n',
      'end\n',
    ]
  );
  assert.equal(stretches.map((stretch) => textOf(markupOf(stretch.children))).join(''), textOf(markupOf(children)));
});

test('an element that ends on a stretch boundary is not opened again empty', () => {
  const stretches = lineStretches([span('comment', '// a\n// b\n'), 'c\n'], 2);
  assert.deepEqual(
    stretches.map((stretch) => markupOf(stretch.children)),
    ['<span class="comment">// a\n// b\n</span>', 'c\n']
  );
});

test('a stretch is told from one that renders otherwise', () => {
  const [first, second] = lineStretches('same\nsame\nsame\nsame\nother\nsame\n', 2);
  assert.equal(second.hash, first.hash, 'the same lines elsewhere');
  assert.notEqual(lineStretches('same\nsame\nother\nsame\n', 2)[1].hash, first.hash, 'other text');

  const [keyword] = lineStretches([span('keyword', 'same\n'), 'same\n'], 2);
  assert.notEqual(keyword.hash, first.hash, 'the same text highlighted');
  assert.notEqual(lineStretches([span('comment', 'same\n'), 'same\n'], 2)[0].hash, keyword.hash, 'under another class');
  assert.notEqual(lineStretches([span('keyword', 'same\nsa'), 'me\n'], 2)[0].hash, keyword.hash, 'over other text');

  // An element opened in an earlier stretch tells the later ones too.
  const within = lineStretches([span('comment', 'a\nb\nsame\nsame\n')], 2);
  assert.notEqual(within[1].hash, first.hash);
});

const memo = () => ({ children: null, lines: 0, stretches: [], starts: [] });
const sameStretches = (made, whole, when) => {
  assert.deepEqual(
    made.map((stretch) => [markupOf(stretch.children), stretch.hash]),
    whole.map((stretch) => [markupOf(stretch.children), stretch.hash]),
    when
  );
};

test('stretches made again from the first change are those made whole, whatever changed', () => {
  const kept = memo();
  const steps = [
    [span('keyword', 'const'), ' a = 1;\n', span('comment', '/* one\n', span('doc', 'two\nthree\nfour'), '\nfive */')],
    [
      span('keyword', 'const'),
      ' a = 1;\n',
      span('comment', '/* one\n', span('doc', 'two\nthree\nfour'), '\nfive */'),
      '\nend\n',
    ],
    [
      span('keyword', 'const'),
      ' a = 1;\n',
      span('comment', '/* one\n', span('doc', 'two\nthree\nfour'), '\nfive */'),
      '\nend\nmore',
    ],
    [
      span('keyword', 'let'),
      ' a = 1;\n',
      span('comment', '/* one\n', span('doc', 'two\nthree\nfour'), '\nfive */'),
      '\nend\nmore',
    ],
    [span('keyword', 'let'), ' a = 1;\n', span('string', '/* one\n'), '\nend\n'],
    ['a\nb\nc\nd\n', ['e\nf', ['\ng\n']], 'h'],
    ['a\nb\nc\nd\n', ['e\nf', ['\ng\nh\n']], 'h'],
    ['a\nb\n'],
  ];
  for (const [index, children] of steps.entries()) {
    sameStretches(lineStretches(children, 2, kept), lineStretches(children, 2), `step ${index}`);
  }
});

test('a code block growing at its end makes again only its last stretches: the characters read go with what it adds', () => {
  const kept = memo();
  const pieces = Array.from({ length: 600 }, (_, index) => `const value${index} = ${index}; // a line of code here\n`);
  const blocks = Array.from({ length: pieces.length / 20 }, (_, at) => pieces.slice(at * 20, at * 20 + 20).join(''));
  const base = [span('keyword', 'const'), ' first = 0;\n'];
  let added = 0;
  let read = 0;
  for (let count = 1; count <= pieces.length; count += 1) {
    // Pieces of 20 lines stay as they are; the last one grows.
    const whole = Math.floor((count - 1) / 20) * 20;
    const kept20 = blocks.slice(0, whole / 20);
    const children = [
      ...base,
      React.createElement('span', { key: 'run' }, ...kept20, pieces.slice(whole, count).join('')),
    ];
    added += pieces[count - 1].length;
    const work = countCharacterWork();
    lineStretches(children, 40, kept);
    read += work.stop();
  }
  assert.ok(read < 40 * added, `read ${read} characters for ${added} added`);
});
