import test from 'node:test';
import assert from 'node:assert/strict';
import katex from 'katex';
import rehypeKatexBase from 'rehype-katex';
import remarkParse from 'remark-parse';
import remarkRehype from 'remark-rehype';
import { unified } from 'unified';

import { dollarFormulas, rehypeKatex, remarkMath } from './markdown-math-plugins';

function run(katexPlugin, source) {
  const processor = unified()
    .use(remarkParse)
    .use(remarkMath, { singleDollarTextMath: false })
    .use(dollarFormulas)
    .use(remarkRehype)
    .use(katexPlugin, { errorColor: 'var(--mx-text-muted)' });
  return processor.runSync(processor.parse(source), source);
}

test('a formula is typeset once and reads as rehype-katex alone draws it', (t) => {
  const source = 'Inline $a^2+b^2$.\n\n$$\n\\int_0^1 x\\,dx\n$$\n\n```math\n\\sum_{k=1}^n k\n```';
  const expected = run(rehypeKatexBase, source);
  const typeset = t.mock.method(katex, 'renderToString');

  assert.deepEqual(run(rehypeKatex, source), expected);
  assert.deepEqual(run(rehypeKatex, source), expected);
  assert.equal(typeset.mock.callCount(), 3);
});

test('a formula that cannot be typeset is not kept', (t) => {
  const source = '$$\n\\unknowncommand+1\n$$';
  const expected = run(rehypeKatexBase, source);
  const typeset = t.mock.method(katex, 'renderToString');

  assert.deepEqual(run(rehypeKatex, source), expected);
  const once = typeset.mock.callCount();
  assert.deepEqual(run(rehypeKatex, source), expected);
  assert.equal(typeset.mock.callCount(), once * 2);
});

test('changing a drawn formula leaves the kept one', () => {
  const source = '$x+1$';
  const expected = run(rehypeKatexBase, source);
  for (let pass = 0; pass < 2; pass += 1) {
    const drawn = run(rehypeKatex, source);
    assert.deepEqual(drawn, expected);
    const formula = drawn.children[0].children[0];
    formula.properties.className.push('changed');
    formula.children.length = 0;
  }
});
