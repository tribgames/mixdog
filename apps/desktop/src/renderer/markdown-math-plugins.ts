import rehypeKatex from 'rehype-katex';
import remarkMath from 'remark-math';
import { ensureKatexTextMetrics, readsAsTex } from './katex-text-metrics';
import { dollarFormulaEnd } from './markdown-math-detect';
import type { Effects, State, TokenizeContext } from './markdown-windows-path';

interface MathSyntaxNode {
  type?: string;
  value?: unknown;
  properties?: unknown;
  children?: MathSyntaxNode[];
  position?: { start: { offset?: number }; end: { offset?: number } };
}

const MATH_CLASS = /^(?:language-math|math-inline|math-display)$/;

function isMathNode(node: MathSyntaxNode): boolean {
  const className = (node.properties as { className?: unknown } | undefined)?.className;
  return Array.isArray(className) && className.some((name) => MATH_CLASS.test(String(name)));
}

function mathSource(node: MathSyntaxNode): string {
  if (node.type === 'text') return String(node.value ?? '');
  return Array.isArray(node.children) ? node.children.map(mathSource).join('') : '';
}

// KaTeX lends characters it has no metrics for (CJK, …) the metrics of 'M',
// which lets their ink cross a fraction bar. Hand it the measured metrics of
// the math sources' characters before rehype-katex lays them out.
export function measureKatexTextGlyphs() {
  return (tree: MathSyntaxNode) => {
    const visit = (parent: MathSyntaxNode) => {
      if (!Array.isArray(parent.children)) return;
      for (const child of parent.children) {
        if (isMathNode(child)) ensureKatexTextMetrics(mathSource(child));
        else visit(child);
      }
    };
    visit(tree);
  };
}

const DOLLAR = 36;

/** The line each tokenizer read last: a line's `$` are asked for one after another. */
const readLines = new WeakMap<TokenizeContext, { index: number; text: string }>();

function tokenizeDollarFormula(this: TokenizeContext, effects: Effects, ok: State, nok: State): State {
  const now = this.now();
  let left = 0;
  const inside: State = (code) => {
    if (left === 0) {
      effects.exit('mathTextData');
      effects.enter('mathTextSequence');
      effects.consume(code);
      effects.exit('mathTextSequence');
      effects.exit('mathText');
      return ok;
    }
    // The formula runs past the text read here: a table cell ends within the line.
    if (code === null || code < 0) return nok(code);
    left -= 1;
    effects.consume(code);
    return inside;
  };
  return (code) => {
    let line = readLines.get(this);
    if (line?.index !== now._index) {
      const start = { ...now, _bufferIndex: 0 };
      const text = this.sliceSerialize({ start, end: { ...now, _bufferIndex: Number.POSITIVE_INFINITY } });
      line = { index: now._index, text };
      readLines.set(this, line);
    }
    const at = Math.max(0, now._bufferIndex);
    left = dollarFormulaEnd(line.text, at) - at - 1;
    if (left < 1) return nok(code);
    effects.enter('mathText');
    effects.enter('mathTextSequence');
    effects.consume(code);
    effects.exit('mathTextSequence');
    effects.enter('mathTextData');
    return inside;
  };
}

/** Remark plugin beside `remarkMath`, whose syntax tree it uses: `$…$` on one line is inline math where
 *  `dollarFormulaEnd` says so. */
export function dollarFormulas(this: { data(): object }) {
  const data = this.data() as { micromarkExtensions?: unknown[] };
  data.micromarkExtensions ??= [];
  data.micromarkExtensions.push({ text: { [DOLLAR]: { name: 'dollarFormula', tokenize: tokenizeDollarFormula } } });
}

/** Remark plugin after `dollarFormulas`: a `$…$` KaTeX cannot read is the text it was written as. */
export function unreadableFormulasAsText() {
  return (tree: MathSyntaxNode, file: { value?: unknown }) => {
    const source = String(file.value ?? '');
    const visit = (parent: MathSyntaxNode) => {
      if (!parent.children) return;
      parent.children = parent.children.map((child) => {
        const { start, end } = child.position ?? {};
        const written = child.type === 'inlineMath' ? source.slice(start?.offset, end?.offset) : '';
        if (written && !written.startsWith('$$') && !readsAsTex(String(child.value))) {
          return { type: 'text', value: written, position: child.position };
        }
        visit(child);
        return child;
      });
    };
    visit(tree);
  };
}

export { rehypeKatex, remarkMath };
