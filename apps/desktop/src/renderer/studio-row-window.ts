// The gallery's rows near its viewport hold their tiles; every other row is one empty box of the same height. Chromium
// walks everything that is laid out at each frame and each layout, hidden or not: a Studio scrolled through and left
// behind another tab would slow the whole window by what it drew.
import { type CSSProperties, type RefObject, useCallback, useLayoutEffect, useState } from 'react';
import { flushSync } from 'react-dom';

import { type JustifiedTile, STUDIO_GRID_GAP } from './studio-gallery-layout';
import { useStudioScrollFollower } from './studio-pane-geometry';
import type { StudioGridSection } from './studio-pane-layout';

/** The rows a gallery without a box holds (hidden, or not laid out yet): nothing says which are near. */
const UNMEASURED_ROWS = 40;

interface RowWindow {
  first: number;
  last: number;
  /** Found from the gallery's own box: a stand-in for it gives way at the first measure. */
  measured: boolean;
  /** The tile that had the keyboard focus, whose row stays: focus would fall to the page with it. */
  focusedId: string;
}

/** The rows between `above` and `below`, two distances from the viewport, by binary search: rows stand in order. */
function rowsWithin(rows: ArrayLike<Element>, above: number, below: number): { first: number; last: number } {
  const reaches = (edge: number) => {
    let low = 0;
    let high = rows.length - 1;
    while (low < high) {
      const middle = (low + high) >> 1;
      if (rows[middle].getBoundingClientRect().bottom > edge) high = middle;
      else low = middle + 1;
    }
    return low;
  };
  return { first: reaches(above), last: reaches(below) };
}

/** Has a gallery hold the rows near where it stands now. */
const placers = new WeakMap<HTMLElement, () => void>();

/** Scrolls the gallery from a layout effect. Its own measure of that commit came before, and its scroll event comes with a
 *  later frame: the rows it lands on are held by the same paint. */
export function scrollStudioGallery(results: HTMLElement, top: number): void {
  results.scrollTop = top;
  placers.get(results)?.();
}

/** Answers whether the row at an index, counted over all sections, holds its tiles. */
export function useStudioRowWindow(
  resultsRef: RefObject<HTMLElement | null>,
  layoutSections: readonly StudioGridSection[]
): (index: number, row: readonly JustifiedTile[]) => boolean {
  const [held, setHeld] = useState<RowWindow | null>(null);
  const place = useCallback(
    (rowsChanged: boolean) => {
      const results = resultsRef.current;
      if (!results) return;
      const height = results.clientHeight;
      if (!height) {
        setHeld((current) => current ?? { first: 0, last: UNMEASURED_ROWS - 1, measured: false, focusedId: '' });
        return;
      }
      const rows = results.querySelectorAll('.studio-grid-row');
      if (!rows.length) return;
      const top = results.getBoundingClientRect().top;
      const within = (margin: number) => rowsWithin(rows, top - margin, top + height + margin);
      const needed = within(height / 2);
      const wanted = within(height);
      const focused = document.activeElement?.closest<HTMLElement>('.studio-tile');
      const focusedId = (focused && results.contains(focused) && focused.dataset.studioAssetId) || '';
      setHeld((current) => {
        const next = { ...wanted, measured: true, focusedId };
        if (!current?.measured) return next;
        const enough = current.first <= needed.first && current.last >= needed.last;
        if (enough && !rowsChanged) return current;
        const same = current.first === wanted.first && current.last === wanted.last && current.focusedId === focusedId;
        return same ? current : next;
      });
    },
    [resultsRef]
  );
  useLayoutEffect(() => {
    const results = resultsRef.current;
    if (!results) return undefined;
    placers.set(results, () => place(false));
    return () => void placers.delete(results);
  }, [place, resultsRef]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each layout of the rows moves them
  useLayoutEffect(() => place(true), [layoutSections, place]);
  useStudioScrollFollower(
    resultsRef,
    useCallback(() => flushSync(() => place(false)), [place])
  );
  return (index, row) =>
    held !== null &&
    ((index >= held.first && index <= held.last) || row.some((tile) => tile.asset.id === held.focusedId));
}

/** The height a row's tiles give it, at any width of the grid. */
export function emptyRowStyle(row: readonly JustifiedTile[], lastRow: boolean, gridWidth: number): CSSProperties {
  if (lastRow) return { paddingTop: `${((row[0].height / gridWidth) * 100).toFixed(3)}%` };
  const ratios = row.reduce((sum, tile) => sum + (tile.height > 0 ? tile.width / tile.height : 1), 0);
  return { paddingTop: `calc((100% - ${STUDIO_GRID_GAP * (row.length - 1)}px) / ${ratios.toFixed(4)})` };
}
