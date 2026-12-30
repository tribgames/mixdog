import rehypeKatexBase from 'rehype-katex';
import remarkMath from 'remark-math';
import { registerIdleReclaim } from './idle-reclaim';
import { ensureKatexTextMetrics, readsAsTex } from './katex-text-metrics';
import { dollarFormulaEnd } from './markdown-math-detect';
import type { Effects, State, TokenizeContext } from './markdown-windows-path';
import { RendererLruCache } from './renderer-lru-cache';

interface MathSyntaxNode {
  type?: string;
  tagName?: string;
  value?: unknown;
  properties?: unknown;
  children?: MathSyntaxNode[];
  position?: { start: { offset?: number }; end: { offset?: number } };
}

const MATH_CLASS = /^(?:language-math|math-inline|math-display)$/;
// Drawn formulas as JSON: no later plugin can change one, and its length is its weight.
const katexCache = new RendererLruCache<string, string>({
  name: 'markdown-katex',
  maxEntries: 256,
  maxChars: 8 * 1024 * 1024,
  measure: (json, key) => key.length + json.length,
});
registerIdleReclaim(() => katexCache.clear());

function nodeClasses(node: MathSyntaxNode): readonly string[] {
  const className = (node.properties as { className?: unknown } | undefined)?.className;
  return Array.isArray(className) ? className.map(String) : [];
}

function isMathNode(node: MathSyntaxNode): boolean {
  return nodeClasses(node).some((name) => MATH_CLASS.test(name));
}

function mathSource(node: MathSyntaxNode): string {
  if (node.type === 'text') return String(node.value ?? '');
  return Array.isArray(node.children) ? node.children.map(mathSource).join('') : '';
}

/** A math code block: `rehype-katex` replaces its whole `<pre>`. */
function isMathBlock(node: MathSyntaxNode): boolean {
  return (
    node.tagName === 'pre' &&
    !!node.children?.some((child) => child.tagName === 'code' && nodeClasses(child).includes('language-math'))
  );
}

/** `rehype-katex`, typesetting a formula once. The key leaves the options out: the app passes one set. */
export function rehypeKatex(options?: Parameters<typeof rehypeKatexBase>[0]) {
  const transform = rehypeKatexBase(options) as unknown as (tree: MathSyntaxNode, file: object) => void;
  return (tree: MathSyntaxNode, file: { messages: unknown[] }) => {
    const visit = (parent: MathSyntaxNode) => {
      const children = parent.children ?? [];
      for (let i = 0; i < children.length; i += 1) {
        const child = children[i];
        const block = isMathBlock(child);
        if (!block && !isMathNode(child)) {
          visit(child);
          continue;
        }
        const display = block || nodeClasses(child).includes('math-display');
        const key = `${display ? 'D' : 'I'}${mathSource(child)}`;
        const kept = katexCache.get(key);
        let drawn: MathSyntaxNode[];
        if (kept === undefined) {
          const box = { type: 'root', children: [child] };
          const messages = file.messages.length;
          transform(box, file);
          drawn = box.children;
          // An error or a warning is reported anew by every parse.
          if (file.messages.length === messages) katexCache.set(key, JSON.stringify(drawn));
        } else {
          drawn = JSON.parse(kept);
        }
        children.splice(i, 1, ...drawn);
        i += drawn.length - 1;
      }
    };
    visit(tree);
  };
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

export { remarkMath };
