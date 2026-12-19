import type { FlowWindow } from './transcript-flow-virtualizer';
import type { LiveAnchor } from './transcript-list-reading-anchor';
import type { TranscriptRowModel } from './transcript-rows';

/** `win`'s mounted and visible ranges moved by `delta` rows, clamped to the `count` rows there are. */
function shiftedWindowBounds(win: FlowWindow, delta: number, count: number) {
  const start = Math.max(0, Math.min(count - 1, win.start + delta));
  const end = Math.max(start, Math.min(count - 1, win.end + delta));
  const visibleStart = Math.max(start, Math.min(end, win.visibleStart + delta));
  const visibleEnd = Math.max(visibleStart, Math.min(end, win.visibleEnd + delta));
  return { start, end, visibleStart, visibleEnd };
}

/** The window the rows mount in this render, carried on from `prevWin` across row changes (prepends, appends, a
 *  selection, a reader's place still to land) so the reader's rows never unmount for a frame. `compute` takes the window
 *  afresh around an anchor row; `indexOfKey` finds a row of `prevRows` among `rows`. */
export function continueFlowWindow({
  rows,
  prevRows,
  prevWin,
  following,
  pendingIndex,
  anchors,
  activeIndexes,
  selectionPinnedIndexes,
  indexOfKey,
  compute,
}: {
  rows: readonly TranscriptRowModel[];
  prevRows: readonly TranscriptRowModel[];
  prevWin: FlowWindow;
  following: boolean;
  pendingIndex: number;
  anchors: readonly LiveAnchor[];
  activeIndexes: readonly number[];
  selectionPinnedIndexes: () => Iterable<number>;
  indexOfKey: (key: unknown, hint: number) => number;
  compute: (anchorIndex: number, useHysteresis: boolean, prev: FlowWindow | null) => FlowWindow;
}): FlowWindow {
  const n = rows.length;
  // Pending reader-place takes priority so target row mounts immediately.
  if (
    !following &&
    pendingIndex >= 0 &&
    (prevWin.start < 0 || pendingIndex < prevWin.start || pendingIndex > prevWin.end)
  ) {
    return compute(pendingIndex, false, prevWin);
  }

  // Following: keep the tail mounted, shifting indices across prepends/head trims
  // so older history pages never force all prepended offscreen rows into the DOM.
  if (following) {
    let baseWin: FlowWindow | null = prevWin;
    let tailWasMounted = prevWin.start >= 0 && prevWin.end >= prevRows.length - 1;
    if (rows !== prevRows && prevWin.start >= 0 && prevWin.end >= prevWin.start) {
      let delta = 0;
      let found = false;
      const hi = Math.min(prevWin.end, prevRows.length - 1);
      for (let i = hi; i >= prevWin.start; i -= 1) {
        const prevKey = prevRows[i]?.key;
        if (prevKey === undefined) continue;
        const nextIdx = indexOfKey(prevKey, i);
        if (nextIdx >= 0) {
          delta = nextIdx - i;
          found = true;
          break;
        }
      }
      if (!found) {
        baseWin = null;
        tailWasMounted = false;
      } else if (delta !== 0 || prevWin.end > n - 1) {
        // Shifted, or clamped to the rows left (a live band let go at a turn's end): the window still holds the rows
        // it held, so the hysteresis below keeps it, and no row above the view is mounted (and measured) for it.
        const shifted = shiftedWindowBounds(prevWin, delta, n);
        baseWin = {
          ...shifted,
          pinnedOutside: prevWin.pinnedOutside
            .map((idx) => idx + delta)
            .filter((idx) => idx >= 0 && idx < n && (idx < shifted.start || idx > shifted.end)),
        };
      }
    }
    if (tailWasMounted && baseWin && baseWin.end < n - 1) {
      const extended: FlowWindow = {
        ...baseWin,
        end: n - 1,
        visibleEnd: n - 1,
        pinnedOutside: baseWin.pinnedOutside.filter((idx) => idx < baseWin.start),
      };
      return compute(-1, true, extended);
    }
    return compute(-1, tailWasMounted, baseWin);
  }

  // Prepend continuity: if any surviving anchor row (or mounted window row) shifted,
  // shift `[start, end]` by the exact delta so visible rows stay mounted.
  if (rows !== prevRows && prevWin.start >= 0 && prevWin.end >= prevWin.start) {
    let delta = 0;
    let found = false;
    for (const candidate of anchors) {
      const nextAnchorIdx = indexOfKey(candidate.key, candidate.index);
      if (nextAnchorIdx >= 0) {
        delta = nextAnchorIdx - candidate.index;
        found = true;
        break;
      }
    }
    if (!found) {
      for (let i = prevWin.start; i <= prevWin.end && i < prevRows.length; i += 1) {
        const prevKey = prevRows[i]?.key;
        if (prevKey === undefined) continue;
        const nextIdx = indexOfKey(prevKey, i);
        if (nextIdx >= 0) {
          delta = nextIdx - i;
          break;
        }
      }
    }
    if (delta !== 0) {
      const shifted = shiftedWindowBounds(prevWin, delta, n);
      const pinnedOutside = activeIndexes.filter(
        (idx) => idx >= 0 && idx < n && (idx < shifted.start || idx > shifted.end)
      );
      return { ...shifted, pinnedOutside };
    }
  }

  // Clamp if rows shrank or expand if selection/active pins changed.
  if (prevWin.start < 0 || prevWin.end >= n) {
    return compute(pendingIndex, false, prevWin);
  }
  let start = prevWin.start;
  let end = prevWin.end;
  for (const idx of selectionPinnedIndexes()) {
    if (idx >= 0 && idx < n) {
      if (idx < start) start = idx;
      if (idx > end) end = idx;
    }
  }
  const pinnedOutside = activeIndexes.filter((idx) => idx >= 0 && idx < n && (idx < start || idx > end));
  if (
    start === prevWin.start &&
    end === prevWin.end &&
    pinnedOutside.length === prevWin.pinnedOutside.length &&
    pinnedOutside.every((v, i) => v === prevWin.pinnedOutside[i])
  ) {
    return prevWin;
  }
  return { ...prevWin, start, end, pinnedOutside };
}
