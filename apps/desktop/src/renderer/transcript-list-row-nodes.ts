import type { ReactNode } from 'react';
import type { FlowWindow } from './transcript-flow-virtualizer';
import type { TranscriptRowModel } from './transcript-rows';

type RenderRow = (row: TranscriptRowModel, index: number, rows: readonly TranscriptRowModel[]) => ReactNode;
type RetainedWindow = Pick<FlowWindow, 'start' | 'end' | 'pinnedOutside'>;

export const paintsNothing = (node: ReactNode) => node === null || node === undefined || node === false;

/** Each row's node and its nearest painted neighbours, computed lazily per
 *  (`rows`, `renderRow`) identity; `retain` bounds cached nodes to the
 *  committed window while keeping blank-neighbour facts. */
export interface TranscriptRowNodes {
  nodeAt(index: number): ReactNode;
  /** The rows the row at `index` is drawn among, and its place in them: those that stay, where it stays itself. */
  among(index: number): { rows: readonly TranscriptRowModel[]; index: number };
  /** Whether the row at `index` paints anything. */
  paints(index: number): boolean;
  /** The nearest row above `index` that paints, or -1. */
  paintedAbove(index: number): number;
  /** The nearest row below `index` that paints, or `rows.length`. */
  paintedBelow(index: number): number;
  /** Keep cached nodes only for the committed `[start, end]` slice and `pinnedOutside`. */
  retain(window: RetainedWindow): void;
}

/** `leaving`: keys of rows drawn while they ease shut; the rows around them already stand as without them, among the
 *  `staying` ones. */
export function createTranscriptRowNodes(
  rows: readonly TranscriptRowModel[],
  renderRow: RenderRow,
  leaving: ReadonlySet<unknown> = new Set(),
  staying: readonly TranscriptRowModel[] = rows.filter((row) => !leaving.has(row.key))
): TranscriptRowNodes {
  const nodes = new Map<number, ReactNode>();
  const painted = new Map<number, boolean>();
  const above = new Map<number, number>();
  const below = new Map<number, number>();
  const leavingAt: number[] = [];
  for (let at = rows.length - 1; at >= 0 && leavingAt.length < leaving.size; at -= 1) {
    if (leaving.has(rows[at]?.key)) leavingAt.push(at);
  }
  const among = (index: number) =>
    leavingAt.length === 0 || leavingAt.includes(index)
      ? { rows, index }
      : { rows: staying, index: index - leavingAt.filter((at) => at < index).length };
  const nodeAt = (index: number): ReactNode => {
    if (!nodes.has(index)) {
      const place = among(index);
      const node = renderRow(rows[index] as TranscriptRowModel, place.index, place.rows);
      nodes.set(index, node);
      painted.set(index, !paintsNothing(node));
    }
    return nodes.get(index);
  };
  const paints = (index: number): boolean => {
    if (index < 0 || index >= rows.length) return false;
    if (leaving.has(rows[index]?.key)) return false;
    const known = painted.get(index);
    if (known !== undefined) return known;
    return !paintsNothing(nodeAt(index));
  };
  const paintedFrom = (cache: Map<number, number>, index: number, step: 1 | -1): number => {
    const known = cache.get(index);
    if (known !== undefined) return known;
    let at = index + step;
    const run: number[] = [];
    while (at >= 0 && at < rows.length && !paints(at)) {
      const cached = cache.get(at);
      if (cached !== undefined) {
        at = cached;
        break;
      }
      run.push(at);
      at += step;
    }
    cache.set(index, at);
    for (const blank of run) cache.set(blank, at);
    return at;
  };
  const paintedAbove = (index: number): number => paintedFrom(above, index, -1);
  const paintedBelow = (index: number): number => paintedFrom(below, index, 1);
  const retain = ({ start, end, pinnedOutside }: RetainedWindow): void => {
    if (nodes.size === 0) return;
    const clampedEnd = start >= 0 ? Math.min(end, rows.length - 1) : -1;
    const hasRange = start >= 0 && clampedEnd >= start;
    if (!hasRange && pinnedOutside.length === 0) {
      nodes.clear();
      return;
    }
    const pinned = pinnedOutside.length > 0 ? new Set(pinnedOutside) : null;
    for (const index of nodes.keys()) {
      if (hasRange && index >= start && index <= clampedEnd) continue;
      if (pinned?.has(index) && index >= 0 && index < rows.length) continue;
      nodes.delete(index);
    }
  };
  return { nodeAt, among, paints, paintedAbove, paintedBelow, retain };
}
