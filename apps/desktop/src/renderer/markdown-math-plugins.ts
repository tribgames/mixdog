import rehypeKatexBase from 'rehype-katex';
import remarkMath from 'remark-math';
import { registerIdleReclaim } from './idle-reclaim';
import { ensureKatexTextMetrics, readsAsTex } from './katex-text-metrics';
import { dollarFormulaEnd } from './markdown-math-detect';
import type { Effects, State, TokenizeContext } from './markdown-windows-path';
import { RendererLruCache } from './renderer-lru-cache';
import { estimateRetainedChars } from './renderer-value-weight';

interface MathSyntaxNode {
  type?: string;
  tagName?: string;
  value?: unknown;
  properties?: unknown;
  children?: MathSyntaxNode[];
  position?: { start: { offset?: number }; end: { offset?: number } };
}

const MATH_CLASS = /^(?:language-math|math-inline|math-display)$/;
const KATEX_CACHE_MAX_ENTRIES = 256;
// A rendered KaTeX HAST subtree is typically ~15-30k chars; 8 Mi chars lets up to 256 entries
// stay resident without thrashing on formula-heavy replies while still bounded by the shared 24 Mi budget.
const KATEX_CACHE_MAX_CHARS = 8 * 1024 * 1024;
const katexCache = new RendererLruCache<string, readonly MathSyntaxNode[]>({
  name: 'markdown-katex',
  maxEntries: KATEX_CACHE_MAX_ENTRIES,
  maxChars: KATEX_CACHE_MAX_CHARS,
  measure: (nodes, key) => key.length + estimateRetainedChars(nodes, KATEX_CACHE_MAX_CHARS),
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

function hasKatexError(nodes: readonly MathSyntaxNode[]): boolean {
  for (const node of nodes) {
    if (nodeClasses(node).includes('katex-error')) return true;
    if (Array.isArray(node.children) && hasKatexError(node.children)) return true;
  }
  return false;
}

/** Deep-clones cached HAST subtrees so downstream plugins never mutate cached nodes. */
function cloneNode(node: MathSyntaxNode): MathSyntaxNode {
  const copy: MathSyntaxNode = { ...node };
  if (node.properties && typeof node.properties === 'object') {
    copy.properties = Object.fromEntries(
      Object.entries(node.properties).map(([name, value]) => [name, Array.isArray(value) ? value.slice() : value])
    );
  }
  if (node.children) copy.children = node.children.map(cloneNode);
  return copy;
}

function isCacheableOptionValue(value: unknown, seen: Set<unknown>): boolean {
  if (value === null || value === undefined || typeof value === 'boolean' || typeof value === 'string') return true;
  if (typeof value === 'number') return Number.isFinite(value);
  if (typeof value !== 'object') return false;
  if (seen.has(value)) return false;
  seen.add(value);
  if (Array.isArray(value)) return value.every((item) => isCacheableOptionValue(item, seen));
  const proto = Object.getPrototypeOf(value);
  if (proto !== Object.prototype && proto !== null) return false;
  return Object.values(value).every((item) => isCacheableOptionValue(item, seen));
}

function serializeOptionsKey(options?: Parameters<typeof rehypeKatexBase>[0]): string | null {
  if (!options) return '';
  // KaTeX can mutate caller-provided `macros` via \gdef and macro entries may be functions.
  if (options.macros !== undefined) return null;
  if (!isCacheableOptionValue(options, new Set())) return null;
  const canonicalize = (value: unknown): unknown => {
    if (Array.isArray(value)) return value.map(canonicalize);
    if (value && typeof value === 'object') {
      return Object.fromEntries(
        Object.entries(value)
          .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
          .map(([k, v]) => [k, canonicalize(v)])
      );
    }
    return value;
  };
  return JSON.stringify(canonicalize(options));
}

function messageCountOf(file: unknown): number {
  const messages = (file as { messages?: unknown } | null | undefined)?.messages;
  return Array.isArray(messages) ? messages.length : 0;
}

/** Wraps `rehype-katex` with a bounded LRU cache keyed by `(displayMode, options, tex)`. */
export function rehypeKatex(options?: Parameters<typeof rehypeKatexBase>[0]) {
  const transform = rehypeKatexBase(options);
  const optionsKey = serializeOptionsKey(options);
  if (optionsKey === null) return transform;
  return (tree: MathSyntaxNode, file: unknown) => {
    const visit = (parent: MathSyntaxNode, ancestors: readonly MathSyntaxNode[]) => {
      const children = parent.children;
      if (!Array.isArray(children)) return;
      for (let i = 0; i < children.length; i += 1) {
        const child = children[i];
        if (child.type !== 'element') continue;
        const classes = nodeClasses(child);
        let displayMode: boolean | null = null;
        if (classes.includes('language-math') || classes.includes('math-display') || classes.includes('math-inline')) {
          displayMode = classes.includes('math-display');
        } else if (child.tagName === 'pre' && Array.isArray(child.children)) {
          const code = child.children.find(
            (grand) =>
              grand.type === 'element' && grand.tagName === 'code' && nodeClasses(grand).includes('language-math')
          );
          if (code) displayMode = true;
        }
        if (displayMode === null) {
          visit(child, [...ancestors, child]);
          continue;
        }
        const key = `${displayMode ? 'D' : 'I'}\0${optionsKey}\0${mathSource(child)}`;
        const known = katexCache.get(key);
        let rendered = known?.map(cloneNode);
        if (!rendered) {
          const beforeMessages = messageCountOf(file);
          const box: MathSyntaxNode = { type: 'root', children: [child] };
          (transform as (root: unknown, vfile: unknown) => void)(box, file);
          const afterMessages = messageCountOf(file);
          if (afterMessages > beforeMessages) {
            const messages = (file as { messages: Array<{ ancestors?: unknown[] }> }).messages;
            for (let m = beforeMessages; m < afterMessages; m += 1) {
              const msg = messages[m];
              if (Array.isArray(msg?.ancestors) && msg.ancestors[0] === box) {
                msg.ancestors = [...ancestors, ...msg.ancestors.slice(1)];
              }
            }
          }
          rendered = box.children ?? [];
          if (rendered.length > 0 && afterMessages === beforeMessages && !hasKatexError(rendered)) {
            katexCache.set(key, rendered.map(cloneNode));
          }
        }
        children.splice(i, 1, ...rendered);
        i += rendered.length - 1;
      }
    };
    visit(tree, [tree]);
  };
}

/** Exposes cache size and clearing for unit tests. */
export function katexCacheStatsForTest(): { size: number; chars: number } {
  return { size: katexCache.size, chars: katexCache.chars() };
}

export function clearKatexCacheForTest(): void {
  katexCache.clear();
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
