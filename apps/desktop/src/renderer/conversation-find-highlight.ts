// The find bar's marks on the rows the list has mounted: CSS custom highlights, which paint over the text without a
// node or a box of their own, so marking never changes a row's height or the reader's place.
import { foldCase } from './conversation-find-hint';

const HIT = 'conversation-find';
const CURRENT = 'conversation-find-current';
/** The text a row shows a match in: message bodies and an open tool round's calls. */
const TEXT_SCOPES = '.message-body, .tool-activity-content, .tool-detail-text';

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

/** The ranges of `needle` (folded) in the text `scope` shows, its controls (a fold's own toggle or hint) left out. */
function rangesIn(scope: Element, needle: string): Range[] {
  const document = scope.ownerDocument;
  const walker = document.createTreeWalker(scope, 4 /* NodeFilter.SHOW_TEXT */);
  const nodes: { node: Text; start: number }[] = [];
  let text = '';
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (node.parentElement?.closest('button')) continue;
    nodes.push({ node: node as Text, start: text.length });
    text += node.nodeValue ?? '';
  }
  const ranges: Range[] = [];
  if (!nodes.length) return ranges;
  const folded = foldCase(text);
  const at = (offset: number, end: boolean): { node: Text; offset: number } => {
    let index = nodes.length - 1;
    while (index > 0 && (nodes[index] as { start: number }).start > offset - (end ? 1 : 0)) index -= 1;
    const entry = nodes[index] as { node: Text; start: number };
    return { node: entry.node, offset: offset - entry.start };
  };
  for (let from = folded.indexOf(needle); from >= 0; from = folded.indexOf(needle, from + needle.length)) {
    const start = at(from, false);
    const end = at(from + needle.length, true);
    const range = document.createRange();
    range.setStart(start.node, start.offset);
    range.setEnd(end.node, end.offset);
    ranges.push(range);
  }
  return ranges;
}

const ROW = '.transcript-virtual-row';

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
    const hits: Range[] = [];
    for (const scope of row.querySelectorAll(TEXT_SCOPES)) {
      if (scope.parentElement?.closest(TEXT_SCOPES)) continue;
      hits.push(...rangesIn(scope, needle));
    }
    const current: Range[] = [];
    if (currentKey !== '' && row.dataset.timelineKey === currentKey) {
      // Whether the row shows its match, or its fold hint takes the mark.
      row.setAttribute('data-find-current', hits.length ? 'text' : 'fold');
      const first = hits.shift();
      if (first) current.push(first);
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
