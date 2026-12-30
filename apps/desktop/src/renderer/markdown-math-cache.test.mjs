import test from 'node:test';
import assert from 'node:assert/strict';
import { unified } from 'unified';
import remarkParse from 'remark-parse';
import remarkRehype from 'remark-rehype';
import rehypeKatexBase from 'rehype-katex';

import {
  clearKatexCacheForTest,
  dollarFormulas,
  katexCacheStatsForTest,
  measureKatexTextGlyphs,
  rehypeKatex,
  remarkMath,
  unreadableFormulasAsText,
} from './markdown-math-plugins';
import { runIdleReclaim } from './idle-reclaim';

function buildProcessor(katexPlugin, options, onMessages) {
  return unified()
    .use(remarkParse)
    .use(remarkMath, { singleDollarTextMath: false })
    .use(dollarFormulas)
    .use(unreadableFormulasAsText)
    .use(remarkRehype)
    .use(measureKatexTextGlyphs)
    .use(katexPlugin, options)
    .use(() => (_tree, file) => {
      onMessages?.(file.messages);
    });
}

function run(katexPlugin, options, source) {
  let messages = [];
  const processor = buildProcessor(katexPlugin, options, (m) => {
    messages = m;
  });
  const tree = processor.runSync(processor.parse(source), source);
  return { tree, messages };
}

test('cached rehypeKatex produces exact unstripped AST equivalence for inline, display, and fenced math', () => {
  clearKatexCacheForTest();
  const options = { errorColor: 'var(--mx-text-muted)' };
  const source = [
    'Inline $a^2 + b^2 = c^2$ and again $a^2 + b^2 = c^2$.',
    '',
    '$$\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}$$',
    '',
    '```math',
    '\\sum_{k=1}^n k = \\frac{n(n+1)}{2}',
    '```',
  ].join('\n');

  const expected = run(rehypeKatexBase, options, source).tree;
  const first = run(rehypeKatex, options, source).tree;
  const second = run(rehypeKatex, options, source).tree;
  assert.deepEqual(first, expected);
  assert.deepEqual(second, expected);
  assert.equal(katexCacheStatsForTest().size, 3);
});

test('cache isolates returned HAST nodes from downstream mutation', () => {
  clearKatexCacheForTest();
  const options = { errorColor: 'var(--mx-text-muted)' };

  const tree1 = run(rehypeKatex, options, 'First $x+1$.').tree;
  const mathNode1 = tree1.children[0].children.find((n) => n.type === 'element');
  mathNode1.properties.className.push('mutated-by-caller');
  mathNode1.children.push({ type: 'text', value: 'corrupted' });

  const tree2 = run(rehypeKatex, options, 'Later $x+1$.').tree;
  const mathNode2 = tree2.children[0].children.find((n) => n.type === 'element');
  assert.equal(mathNode2.properties.className.includes('mutated-by-caller'), false);
  assert.equal(JSON.stringify(mathNode2).includes('corrupted'), false);
});

test('cache bypasses options with macros or non-serializable values and preserves diagnostics with real ancestors', () => {
  clearKatexCacheForTest();
  const outA = JSON.stringify(run(rehypeKatex, { macros: { '\\foo': 'A' } }, '$$\n\\foo\n$$').tree);
  const outB = JSON.stringify(run(rehypeKatex, { macros: { '\\foo': 'B' } }, '$$\n\\foo\n$$').tree);
  assert.notEqual(outA, outB);
  assert.equal(katexCacheStatsForTest().size, 0);

  // Unknown TeX command inside a blockquote emits a vfile warning with real document ancestors;
  // it must not be cached and its ancestor chain must match stock rehype-katex.
  const options = { errorColor: 'var(--mx-text-muted)' };
  const nestedError = '> $$\n> \\unknowncommand+1\n> $$';
  const baseRes = run(rehypeKatexBase, options, nestedError);
  const r1 = run(rehypeKatex, options, nestedError);
  const r2 = run(rehypeKatex, options, nestedError);
  const ancestorTags = (msg) => (msg.ancestors ?? []).map((n) => n.tagName ?? n.type);
  assert.ok(baseRes.messages.length > 0, 'baseline should record diagnostic message');
  assert.equal(r1.messages.length, baseRes.messages.length);
  assert.equal(r2.messages.length, baseRes.messages.length);
  assert.deepEqual(ancestorTags(r1.messages[0]), ancestorTags(baseRes.messages[0]));
  assert.deepEqual(ancestorTags(r2.messages[0]), ancestorTags(baseRes.messages[0]));
  assert.equal(katexCacheStatsForTest().size, 0);
});

test('cache separates display mode and options, holds 100 distinct formulas without thrashing, enforces 256-entry cap, and clears on idle reclaim', () => {
  clearKatexCacheForTest();
  const optA = { errorColor: '#111111' };
  const optB = { errorColor: '#222222' };

  run(rehypeKatex, optA, '$x+1$\n\n$$\nx+1\n$$');
  assert.equal(katexCacheStatsForTest().size, 2);
  run(rehypeKatex, optB, '$x+1$');
  assert.equal(katexCacheStatsForTest().size, 3);

  // 100 distinct medium formulas must fit without thrashing the char budget.
  clearKatexCacheForTest();
  const hundred = Array.from({ length: 100 }, (_, i) => `- $\\sum_{k=1}^{${i + 1}} \\frac{k}{${i + 2}}$`).join('\n');
  run(rehypeKatex, optA, hundred);
  assert.equal(katexCacheStatsForTest().size, 100);

  // 300 distinct short formulas must hit the 256-entry cap (not evicted early by char limit).
  clearKatexCacheForTest();
  const threeHundred = Array.from({ length: 300 }, (_, i) => `$a_{${i}}$`).join(' ');
  run(rehypeKatex, optA, threeHundred);
  assert.equal(katexCacheStatsForTest().size, 256);

  // Idle cache reclaim clears the cache.
  runIdleReclaim();
  assert.equal(katexCacheStatsForTest().size, 0);
});

