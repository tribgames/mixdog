// The find bar's marks on the rows the list has mounted: CSS custom highlights, which paint over the text without a
// node or a box of their own, so marking never changes a row's height or the reader's place.
import { foldCase } from './conversation-find-hint';

const HIT = 'conversation-find';
const CURRENT = 'conversation-find-current';
/** The text a row shows a match in: message bodies and an open tool round's calls, over the working line or under it. */
const TEXT_SCOPES = '.message-body, .tool-activity-work-steps, .tool-activity-content, .tool-detail-text';

interface HighlightSet {
  add(range: Range): unknown;
  delete(range: Range): boolean;
  priority?: number;
}

function registry(): { hits: HighlightSet; current: HighlightSet } | null {
  const highlights = (globalThis as { CSS?: { highlights?: Map<string, HighlightSet> } }).CSS?.highlights;
  const Highlight = (globalThis as { Highlight?: new () => HighlightSet }).Highlight;
  // A browser without custom highlights (Safari before 17.2) counts and steps with no marks.
  if (!highlights || typeof Highlight !== 'function') return null;
  let hits = highlights.get(HIT);
  if (!hits) {
    hits = new Highlight();
    highlights.set(HIT, hits);
  }
  let current = highlights.get(CURRENT);
  if (!current) {
    current = new Highlight();
    current.priority = 1;
    highlights.set(CURRENT, current);
  }
  return { hits, current };
}

/** The text each block parked out of the DOM showed, by the box standing for it (markdown-block.tsx). */
const parkedTexts = new WeakMap<Element, string>();

export function rememberParkedText(box: Element, text: string): void {
  parkedTexts.set(box, text);
}

/** The pieces of text `scope` shows in reading order: its text nodes, its controls (a fold's own toggle or hint) left
 *  out, and a parked block's box as the text the block showed. */
function piecesOf(scope: Element): { node: Node; text: string; parked: boolean }[] {
  const walker = scope.ownerDocument.createTreeWalker(scope, 1 | 4 /* NodeFilter.SHOW_ELEMENT | SHOW_TEXT */);
  const pieces: { node: Node; text: string; parked: boolean }[] = [];
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (node.nodeType !== 3) {
      const parked = parkedTexts.get(node as Element);
      if (parked !== undefined) pieces.push({ node, text: parked, parked: true });
      continue;
    }
    if (node.parentElement?.closest('button')) continue;
    pieces.push({ node, text: node.nodeValue ?? '', parked: false });
  }
  return pieces;
}

/** The text `element` shows, as find reads it. */
export function shownTextOf(element: Element): string {
  return piecesOf(element)
    .map((piece) => piece.text)
    .join('');
}

/** A match in a parked block: the block's box, and how far into the box's text it begins. */
interface ParkedHit {
  readonly box: Element;
  readonly ratio: number;
}
type Hit = Range | ParkedHit;
const inDom = (hit: Hit): hit is Range => !('box' in hit);

/** The matches of `needle` (folded) in the text `scope` shows, in reading order. */
function hitsIn(scope: Element, needle: string): Hit[] {
  const document = scope.ownerDocument;
  const pieces: { node: Node; text: string; parked: boolean; start: number }[] = [];
  let text = '';
  for (const piece of piecesOf(scope)) {
    pieces.push({ ...piece, start: text.length });
    text += piece.text;
  }
  const hits: Hit[] = [];
  if (!pieces.length) return hits;
  const folded = foldCase(text);
  const at = (offset: number, end: boolean) => {
    let index = pieces.length - 1;
    while (index > 0 && (pieces[index] as { start: number }).start > offset - (end ? 1 : 0)) index -= 1;
    const piece = pieces[index] as (typeof pieces)[number];
    return { piece, offset: offset - piece.start };
  };
  for (let from = folded.indexOf(needle); from >= 0; from = folded.indexOf(needle, from + needle.length)) {
    const start = at(from, false);
    const end = at(from + needle.length, true);
    if (start.piece.parked) {
      hits.push({ box: start.piece.node as Element, ratio: start.offset / Math.max(1, start.piece.text.length) });
    } else if (end.piece.parked) {
      hits.push({ box: end.piece.node as Element, ratio: 0 });
    } else {
      const range = document.createRange();
      range.setStart(start.piece.node, start.offset);
      range.setEnd(end.piece.node, end.offset);
      hits.push(range);
    }
  }
  return hits;
}

const ROW = '.transcript-virtual-row';

/** Every match of `needle` (folded) in the text `row` shows, in reading order. */
function rowHits(row: Element, needle: string): Hit[] {
  const hits: Hit[] = [];
  for (const scope of row.querySelectorAll(TEXT_SCOPES)) {
    if (scope.parentElement?.closest(TEXT_SCOPES)) continue;
    hits.push(...hitsIn(scope, needle));
  }
  return hits;
}

/** Whether a match of `query` in the text of `box` stands outside the part of it `box` shows. */
export function cutsMatch(box: Element, query: string): boolean {
  const needle = foldCase(query);
  const shown = box.getBoundingClientRect();
  return (needle ? hitsIn(box, needle).filter(inDom) : []).some((hit) => {
    const { top, bottom } = hit.getBoundingClientRect();
    return bottom <= shown.top || top >= shown.bottom;
  });
}

/** Where on screen the match of `query` the find bar marks current in `row` (its first) stands, or null when the row
 *  shows none. `parked`: it is in a parked block, where only the box's height tells its place. */
export function currentMatchRect(row: Element, query: string): { top: number; height: number; parked: boolean } | null {
  const needle = foldCase(query);
  const first = needle ? rowHits(row, needle)[0] : undefined;
  if (!first) return null;
  if (inDom(first)) {
    const rect = first.getBoundingClientRect();
    return { top: rect.top, height: rect.height, parked: false };
  }
  const rect = first.box.getBoundingClientRect();
  return { top: rect.top + rect.height * first.ratio, height: 0, parked: true };
}

/** One find bar's marks over the rows of `root`: painted whole when the query or the current row changes, and row by
 *  row after that, only for the rows a change in the list touched (a row mounted, a reply streaming in). */
export function createFindPainter(root: Element) {
  const painted = new Map<Element, { hits: Range[]; current: Range[] }>();
  const sets = registry();
  let needle = '';
  let currentKey = '';
  const clearRow = (row: Element): void => {
    const marks = painted.get(row);
    if (marks) {
      for (const range of marks.hits) sets?.hits.delete(range);
      for (const range of marks.current) sets?.current.delete(range);
      painted.delete(row);
    }
    if (row.hasAttribute('data-find-current')) row.removeAttribute('data-find-current');
  };
  const paintRow = (row: HTMLElement): void => {
    clearRow(row);
    if (!needle || !row.isConnected) return;
    const found = rowHits(row, needle);
    const hits = found.filter(inDom);
    const current: Range[] = [];
    if (currentKey !== '' && row.dataset.timelineKey === currentKey) {
      // Whether the row shows its match, or its fold hint takes the mark.
      row.setAttribute('data-find-current', found.length ? 'text' : 'fold');
      // One in a parked block is marked once the block is back.
      const first = found[0];
      if (first && inDom(first)) current.push(hits.shift() as Range);
    }
    if (!hits.length && !current.length) return;
    painted.set(row, { hits, current });
    for (const range of hits) sets?.hits.add(range);
    for (const range of current) sets?.current.add(range);
  };
  const clear = (): void => {
    for (const row of [...painted.keys()]) clearRow(row);
    root.querySelector(`${ROW}[data-find-current]`)?.removeAttribute('data-find-current');
  };
  return {
    /** Marks every match in the mounted rows, the first one of the current row strongly. */
    paint(query: string, key: string): void {
      clear();
      needle = foldCase(query);
      currentKey = key;
      for (const row of root.querySelectorAll<HTMLElement>(ROW)) paintRow(row);
    },
    /** Marks again only the rows the list's changes touched. */
    update(records: readonly MutationRecord[]): void {
      const touched = new Set<HTMLElement>();
      for (const record of records) {
        const target = record.target instanceof Element ? record.target : record.target.parentElement;
        const row = target?.closest<HTMLElement>(ROW);
        if (row) touched.add(row);
        for (const node of record.addedNodes) {
          if (!(node instanceof Element)) continue;
          if (node.matches(ROW)) touched.add(node as HTMLElement);
          for (const inner of node.querySelectorAll<HTMLElement>(ROW)) touched.add(inner);
        }
      }
      for (const row of [...painted.keys()]) if (!row.isConnected) clearRow(row);
      for (const row of touched) paintRow(row);
    },
    clear,
  };
}
