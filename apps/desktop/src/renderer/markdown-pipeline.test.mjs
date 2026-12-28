import test from 'node:test';
import assert from 'node:assert/strict';

import { loadMarkdownMathSupport, parseMarkdownToHast } from './markdown-ast';
import { containsMarkdownMath, scanMarkdownMath } from './markdown-math-detect';
import { markdownPlainText } from './markdown-plain-text';
import { healStreamingMarkdownTail } from './streaming-markdown';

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

const raw = String.raw;

// Each text with the TeX of the `$…$` formulas in it.
const DOLLARS = [
  [raw`Let $A$, $\neg A$ and $A \rightarrow B$ hold.`, 'A', raw`\neg A`, raw`A \rightarrow B`],
  [raw`값은 $x$입니다. 변수$y$는 $v$(속도)와 같다`, 'x', 'y', 'v'],
  ['| $A$ | $5 |\n|---|---|\n|$\\neg A$|$x+1$|\n| $10 | $20 |', 'A', raw`\neg A`, 'x+1'],
  ['## 정리 $a^2+b^2=c^2$\n\n- $n$-th\n\n> $f(x)$', 'a^2+b^2=c^2', 'n', 'f(x)'],
  ['[$x$](https://a.com) and **$y$**입니다, *$z$*', 'x', 'y', 'z'],
  ['`$x$` then $x$ and `$HOME`', 'x'],
  [raw`$x_{max}$, $\frac{distance}{time}$, $\triangle ABC$`, 'x_{max}', raw`\frac{distance}{time}`, raw`\triangle ABC`],
  [raw`$2 + 2 = 4$, $10^{-3}$, $2n+1$, $O(n)$, $[0, x)$`, '2 + 2 = 4', '10^{-3}', '2n+1', 'O(n)', '[0, x)'],
  ['$|x|$ is a length', '|x|'],
  [raw`$a^* b^*$ and $x_1 * y_1$ go on`, 'a^* b^*', 'x_1 * y_1'],
  ['$x$ costs $5 and $y$ costs $10, not US$ 7', 'x', 'y'],
  ['가격 $5, 수량 $n$개, 합계 $5n$ 원', 'n', '5n'],
  [raw`\$5 and $x$`, 'x'],
  ['$5 and $10'],
  ['$5-$10, $5–$10, ($5/$10)'],
  ['US$ 1,200 = R$ 6,000'],
  ['R$ 12'],
  ['$1 = R$ 5,40'],
  ['We get $1 = A$\n2. Then done', '1 = A'],
  ['$5k (or 6k in US$)'],
  ['$PV = nRT$, $F = ma$, $CO_2$, $H₂O$', 'PV = nRT', 'F = ma', 'CO_2', 'H₂O'],
  ['$1/2$, $0$, $5$, $[0, 1]$, $(2, 3)$, $-1$', '1/2', '0', '5', '[0, 1]', '(2, 3)', '-1'],
  [raw`$50\%$와 $x ∈ ℝ$, $a ≤ b$, $90°$`, raw`50\%`, 'x ∈ ℝ', 'a ≤ b', '90°'],
  ['| $5 | $0$ | $10 |\n|---|---|---|\n|$5|$10|$1/2$|', '0', '1/2'],
  ['$5, $10; $5,$10; $20/$30; $5~$10; $1,000~$2,000'],
  ['5$ - 6$, 5$, 6$'],
  ['$5 (was 6$)'],
  ['$5, was 6$ and $5. 10$ off'],
  ['$5, 6 US$ in all'],
  ['$a = 5; $b = 6 and $x=$y'],
  ['^$|^#$ and s/$/$/ and $1$2'],
  ['월 $20(연 $200)'],
  ['$3.5/$15, 입력 $5 / 출력 $25'],
  ['$2k+1$ and $2m - 1$', '2k+1', '2m - 1'],
  ['$0.5M$, $2m$, $5k, $10k'],
  ['$AB$, $Id$, $PATH$, $(TOP)$, $DB_ID$'],
  ['$PATH and $HOME'],
  ['echo $PATH:$HOME/bin'],
  ['$HOME, $PATH$ and $user_id$'],
  // biome-ignore lint/suspicious/noTemplateCurlyInString: shell text
  ['${name} and ${a}_${b}'],
  ['$1, $2 and $_ or $?'],
  ['$a = $b + $c; $a=1;$b=2; $i<$n'],
  ["$('div').hide(), $(this) and $(A)$(B)"],
  [raw`^\d+$|^\w+$, (foo$|bar$), ^[$a-z]+$, ($|\s), [$a-z]$`],
  [raw`$HOME\bin$ and $\d+\.x$`],
  ['a lone $ here, 5$ there'],
  [raw`\$x\$ and \$x$`],
  ['$x costs `a$` more'],
  ['$속도$ and $x is y$'],
  ['$x\n+ y$'],
  ['Matches [$a-z] or [$0-9] or [a-z$]'],
  ['Compare ($5), (6$)'],
  ['$[0, 1)$ and $(0, 1]$ but $f(x]$', '[0, 1)', '(0, 1]'],
  ["echo '$0' '$?' '$*'"],
  ["'$a' == '$?'"],
  ["$f'(x)$ and \"$x$\" and '$y$'", "f'(x)", 'x', 'y'],
  ['**$x$**입니다. 다음 문장', 'x'],
  ['`echo $a-1$` and ``ps $$ | grep $x$ `` done'],
  ['1. run\n\n   ```sh\n   echo $$ $a-1$ `date`\n   ```\n\n~~~\n$x$\n~~~\nend'],
  ['```sh\necho $$\n```\n\nso $x$ holds', 'x'],
  ['a ` tick, $x$ here', 'x'],
  ['`` `a` `` $x$ ``b``', 'x'],
  ['`` `a` `` $$x+1$$ ``b``', 'x+1'],
  ['`~/config` and $x$ and `done`', 'x'],
  ['a ` tick\n\n$x$ and ` again', 'x'],
];

/** The TeX of the typeset formulas in `source`, in order. */
function formulas(source) {
  const found = [];
  const visit = (node) => {
    if (node.tagName === 'annotation') found.push(node.children[0].value);
    else node.children?.forEach(visit);
  };
  visit(parseMarkdownToHast(source));
  return found;
}

test('a pair of $ on one line is math only where it encloses a formula', async () => {
  const asText = new Map(DOLLARS.map(([source]) => [source, ast(source)]));
  await loadMarkdownMathSupport();
  for (const [source, ...expected] of DOLLARS) {
    assert.deepEqual(formulas(source), expected, source);
    if (expected.length > 0) assert.ok(containsMarkdownMath(source), source);
    else {
      assert.equal(ast(source), asText.get(source), source);
      if (!source.includes('`')) assert.ok(!containsMarkdownMath(source), source);
    }
    let scan = null;
    let shown = [];
    for (let end = 1; end <= source.length; end += 1) {
      const text = source.slice(0, end);
      const next = scanMarkdownMath(scan, text);
      scan = next.scan;
      assert.equal(next.math, scanMarkdownMath(null, text).math, text);
      const now = formulas(healStreamingMarkdownTail(text));
      // A table's row waits until its delimiter row: what showed before never turns back.
      assert.deepEqual(now.slice(0, shown.length), shown, `${text} takes a formula back`);
      assert.deepEqual(now, expected.slice(0, now.length), text);
      shown = now;
    }
  }
  assert.equal(ast('$x+1$ a'), ast('$$x+1$$ a'));
  for (const source of [raw`run $DIR\bin$ now`, raw`in $C:\Users\name$ here`]) {
    const shown = parseMarkdownToHast(source).children[0].children;
    assert.equal(shown.map((node) => node.value ?? node.children[0].value).join(''), source);
    assert.deepEqual(formulas(source), []);
  }
  assert.match(ast(raw`$$\foo$$`), /^p\(span\(/, 'TeX between $$ shows its error');
  for (const strong of ['$x$', '$$x$$', '`x`', '50%']) {
    const text = `**${strong}**입니다. 다음 문장`;
    for (let end = text.indexOf('입'); end <= text.length; end += 1) {
      assert.equal(healStreamingMarkdownTail(text.slice(0, end)), text.slice(0, end));
    }
  }
  assert.equal(healStreamingMarkdownTail('Here is `foo $x$'), 'Here is `foo $x$`');
  assert.deepEqual(formulas('| a | b |\n|---|---|\n|$5|6$|'), [], 'a pair ends at its cell');
  assert.match(ast('**값은 $y$**입니다'), /^p\(strong\("값은 ",span\(.*\)\),"입니다"\)$/);
  assert.equal(await markdownPlainText(raw`값은 $\neg A$입니다, $5`), raw`값은 \neg A입니다, $5`);
  assert.deepEqual(formulas('$$x$$ and\n\n$$\ny z\n$$\n\n```math\nw\n```\n\n```sh\n$x$\n```'), ['x', 'y z', 'w\n']);
});
