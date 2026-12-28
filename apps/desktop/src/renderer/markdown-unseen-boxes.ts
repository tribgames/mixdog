import { textHash } from './list-carry';
import type { ParkedBlock, UnseenBoxes } from './markdown-block-parking';
import type { MarkdownAstChild, MarkdownUnit } from './markdown-document';
import { LOCAL_IMAGE_TAG } from './markdown-plugins';
import { RendererLruCache } from './renderer-lru-cache';

/** A reply of fewer blocks is drawn whole at once. */
const DRAWN_WHOLE_BLOCKS = 200;
// What a block about takes in the reading column: only the length of the scrollbar tells of an error.
const LINE_PX = 26;
const LINE_CHARS = 90;
const TEXT_GAPS = [0, 14] as const;
const GAPS: Record<string, readonly [before: number, after: number]> = {
  h1: [24, 8],
  h2: [24, 8],
  h3: [24, 8],
  pre: [18, 18],
  table: [18, 18],
  span: [18, 18],
};
/** What a block cannot be rebuilt around unseen (markdown-block-parking.ts HELD_CONTENT). */
const HELD = new Set(['img', 'video', 'audio', 'iframe', 'canvas', 'object', 'embed', 'details', LOCAL_IMAGE_TAG]);

type Size = readonly [height: number, before: number, after: number];
/** What the blocks of long replies took when last drawn, by the reply's text: a reply drawn again stands as it stood. */
const sizesOf = new RendererLruCache<string, Map<string, Size>>({
  name: 'markdown-block-sizes',
  maxEntries: 16,
  maxChars: 1024 * 1024,
  measure: (sizes) => 64 + sizes.size * 48,
});

const textOf = (node: MarkdownAstChild): string =>
  node.type === 'text' ? (node.value ?? '') : (node.children ?? []).map(textOf).join('');
const holds = (node: MarkdownAstChild): boolean => HELD.has(node.tagName ?? '') || (node.children ?? []).some(holds);

const rowsOf = (node: MarkdownAstChild): number =>
  node.tagName === 'tr' ? 1 : (node.children ?? []).reduce((sum, child) => sum + rowsOf(child), 0);

function linesOf(tag: string, node: MarkdownAstChild, text: string): number {
  // A formula's text is its glyphs and its source over again.
  if (tag === 'span') return 1.6;
  if (tag === 'table') return 1.5 * rowsOf(node);
  const empty = tag === 'pre' ? 1 : 0;
  return text.split('\n').reduce((sum, line) => sum + Math.max(empty, Math.ceil(line.length / LINE_CHARS)), 0);
}

function estimate(node: MarkdownAstChild, text: string): Size {
  const tag = node.tagName ?? '';
  return [linesOf(tag, node, text) * LINE_PX, ...(GAPS[tag] ?? TEXT_GAPS)];
}

/** What the blocks of a long reply stand as until the reader is near them; null for a reply of a common length. */
export function boxesOfUnseen(units: readonly MarkdownUnit[], source: string): UnseenBoxes | null {
  const blocks = units.filter((unit) => unit.node?.type === 'element');
  if (blocks.length <= DRAWN_WHOLE_BLOCKS) return null;
  const mark = `${source.length}:${textHash(source)}`;
  const sizes = sizesOf.get(mark) ?? new Map<string, Size>();
  const boxes = new Map<string, ParkedBlock>();
  // The reply's first and last block have no box (measureBlock).
  for (let at = 1; at < blocks.length - 1; at += 1) {
    const { key } = blocks[at];
    const node = blocks[at].node as MarkdownAstChild;
    if (holds(node)) continue;
    const text = textOf(node);
    const [height, before, after] = sizes.get(key) ?? estimate(node, text);
    boxes.set(key, { height, before, after, beside: [blocks[at - 1].key, blocks[at + 1].key], basis: '', text });
  }
  return {
    boxes,
    drawn(id, { height, before, after }) {
      sizes.set(id, [height, before, after]);
      sizesOf.set(mark, sizes);
    },
  };
}
