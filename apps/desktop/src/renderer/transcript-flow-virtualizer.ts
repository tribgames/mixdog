import { keptFrom } from './list-carry';
import { ceilRowHeight } from './transcript-list-geometry';
import { TranscriptRowSums } from './transcript-row-sums';
import type { TranscriptRowModel } from './transcript-rows';
import { noteScrollJumpEvent } from './transcript-scroll-jump-log';
import {
  TRANSCRIPT_BOTTOM_SPACER,
  TRANSCRIPT_ROW_ESTIMATE,
  TRANSCRIPT_VIRTUAL_OVERSCAN,
  type TranscriptVirtualMeasurement,
} from './transcript-virtual-cache';

/** A row's height before it is measured, by its index in the rows given with it. The model keeps the estimate it took
 *  for a row while that row and the rows before it are the ones it was taken with; the members name what else moves one. */
export type TranscriptRowEstimate = ((index: number) => number) & {
  /** Moves when an estimate already taken may differ for a reason outside the rows (a width, a surface, estimates let
   *  go): every row is estimated again. */
  readonly epoch?: () => number;
  /** The first row before `kept` whose estimate may differ between `prior` and `rows`, which share their first `kept`
   *  rows (`kept` when none): what a row paints may be read from rows after it. */
  readonly changedBefore?: (
    rows: readonly TranscriptRowModel[],
    prior: readonly TranscriptRowModel[],
    kept: number
  ) => number;
};

export interface FlowWindow {
  /** Inclusive start index of the contiguous normal-flow slice (-1 when empty). */
  readonly start: number;
  /** Inclusive end index of the contiguous normal-flow slice (-1 when empty). */
  readonly end: number;
  /** Inclusive start index of the visible viewport range (-1 when empty). */
  readonly visibleStart: number;
  /** Inclusive end index of the visible viewport range (-1 when empty). */
  readonly visibleEnd: number;
  /** Active/waiting rows kept mounted outside `[start, end]` via absolute out-of-flow slots. */
  readonly pinnedOutside: readonly number[];
}

// The farthest one frame takes the view before the list hears of it: a page goes 0.9 of a view, a wheel or a fling set off
// from rest up to 1.2.
const STEP_VIEWS = 1.25;
// A reader who has scrolled this much of a view in one go is on their way, not nudging a line into place. Their scroll goes
// by px, however tall the view is: the fastest wheel measured took the view 2,000 px while a frame was held for 130 ms.
const SCROLLING_VIEWS = 0.5;
const SCROLLING_STEP_PX = 2000;
// What is mounted beyond it at one time, so that not every step mounts rows.
const REFILL_VIEWS = 0.5;
// What mounted rows may grow by, or a reply add under them, before the rows farthest from the view are let go for it.
const GROWTH_VIEWS = 1.25;
const GROWTH_PX = 600;

/** How far past a view `viewportHeight` px tall rows are mounted, on either side and whichever way the view last went:
 *  never less than `leastPx`, so that no step shows a place without its rows, and filled up to `overscanPx`. `scrolledPx`:
 *  how far the reader's scrolling under way has gone. */
export function transcriptReach(viewportHeight: number, scrolledPx: number): { overscanPx: number; leastPx: number } {
  const scrolling = scrolledPx >= viewportHeight * SCROLLING_VIEWS;
  const leastPx = Math.max(viewportHeight * STEP_VIEWS, scrolling ? SCROLLING_STEP_PX : 0);
  return { leastPx, overscanPx: leastPx + viewportHeight * REFILL_VIEWS };
}

export const EMPTY_FLOW_WINDOW: FlowWindow = {
  start: -1,
  end: -1,
  visibleStart: -1,
  visibleEnd: -1,
  pinnedOutside: [],
};

export function flowMountedWindowsEqual(a: FlowWindow, b: FlowWindow): boolean {
  if (a.start !== b.start || a.end !== b.end || a.pinnedOutside.length !== b.pinnedOutside.length) {
    return false;
  }
  for (let i = 0; i < a.pinnedOutside.length; i += 1) {
    if (a.pinnedOutside[i] !== b.pinnedOutside[i]) return false;
  }
  return true;
}

/** How many rows a list put away keeps mounted. */
const PUT_AWAY_ROWS = 24;

/** What of `win` a list put away keeps mounted, to be shown again as it is: the rows in view, and those around them up
 *  to its bound. */
export function putAwayFlowWindow(
  win: FlowWindow,
  visible: { start: number; end: number },
  activeIndexes: readonly number[]
): FlowWindow {
  if (win.start < 0 || win.end - win.start < PUT_AWAY_ROWS) return win;
  const from = Math.min(Math.max(visible.start, win.start), win.end);
  const to = Math.max(from, Math.min(visible.end, win.end));
  const spare = Math.max(0, PUT_AWAY_ROWS - (to - from + 1));
  const below = Math.min(spare >> 1, win.end - to);
  const start = Math.max(win.start, from - (spare - below));
  const end = to + below;
  return {
    start,
    end,
    visibleStart: from,
    visibleEnd: to,
    pinnedOutside: activeIndexes.filter((index) => index >= 0 && (index < start || index > end)),
  };
}

/** The rows `win` mounts out of `count`, ascending: in-flow rows with the pinned-outside rows before and after them. */
export function mountedFlowRows(win: FlowWindow, count: number): { index: number; pinnedOutside: boolean }[] {
  const mounted: { index: number; pinnedOutside: boolean }[] = [];
  const start = win.start;
  const end = start >= 0 ? Math.min(win.end, count - 1) : -1;
  const pinnedBefore: number[] = [];
  const pinnedAfter: number[] = [];
  for (const idx of win.pinnedOutside) {
    if (idx < 0 || idx >= count) continue;
    if (start >= 0 && idx >= start && idx <= end) continue;
    if (start < 0 || idx < start) pinnedBefore.push(idx);
    else pinnedAfter.push(idx);
  }
  for (const idx of pinnedBefore) mounted.push({ index: idx, pinnedOutside: true });
  if (start >= 0 && end >= start) {
    for (let i = start; i <= end; i += 1) {
      mounted.push({ index: i, pinnedOutside: false });
    }
  }
  for (const idx of pinnedAfter) mounted.push({ index: idx, pinnedOutside: true });
  return mounted;
}

/**
 * Pure geometry model for normal-flow spacer virtualization.
 *
 * Mounted rows `[window.start .. window.end]` flow natively in CSS so streaming,
 * markdown parse, disclosure toggles, and pane resizes lay out in one browser
 * pass without clipping or per-row `top` writes. Unmounted rows above and below
 * are represented by two spacer divs whose heights are the sums of the sizes they stand for.
 */
export class TranscriptFlowModel {
  private rows: readonly TranscriptRowModel[] = [];
  private estimateRow: TranscriptRowEstimate = () => TRANSCRIPT_ROW_ESTIMATE;
  private estimateEpoch: number | undefined;
  private measured = new Map<unknown, number>();
  /** Each row's size once whatever eases in it has landed, as taken last; rows from `sizesFrom` on are taken again. */
  private readonly sizes = new TranscriptRowSums();
  private sizesFrom = 0;
  private cachedMeasurements: TranscriptVirtualMeasurement[] | null = null;
  private indexByKey = new Map<unknown, number>();
  private keyIndexDirty = true;
  /** Rows easing their height (transcript-height-motion.tsx): what each paints this frame less the size it lands at,
   *  which is its measurement. Kept beside the offsets, so a frame costs as many steps as rows move, not as rows exist;
   *  a row that stops before landing keeps the size it lands at. */
  private easing = new Map<unknown, number>();
  private easingAt: { index: number; delta: number }[] | null = [];

  get count(): number {
    return this.rows.length;
  }

  getRows(): readonly TranscriptRowModel[] {
    return this.rows;
  }

  /** Sizes from row `index` on are taken again. */
  private staleFrom(index: number): void {
    this.sizesFrom = Math.min(this.sizesFrom, index);
    this.cachedMeasurements = null;
  }

  setRows(rows: readonly TranscriptRowModel[], estimateRow: TranscriptRowEstimate): void {
    const prior = this.rows;
    this.rows = rows;
    if (estimateRow !== this.estimateRow) {
      this.estimateRow = estimateRow;
      this.staleFrom(0);
    }
    if (rows === prior) return;
    const kept = keptFrom(rows, prior);
    this.staleFrom(kept > 0 ? Math.min(kept, estimateRow.changedBefore?.(rows, prior, kept) ?? kept) : 0);
    this.easingAt = null;
    if (!this.keyIndexDirty) {
      for (let i = kept; i < prior.length; i += 1) {
        const key = prior[i].key;
        if ((this.indexByKey.get(key) ?? -1) >= kept) this.indexByKey.delete(key);
      }
      for (let i = kept; i < rows.length; i += 1) this.indexByKey.set(rows[i].key, i);
    }
    if (this.measured.size > rows.length) {
      const liveKeys = new Set<unknown>(rows.map((row) => row.key));
      for (const key of [...this.measured.keys()]) {
        if (!liveKeys.has(key)) this.measured.delete(key);
      }
    }
    for (const key of [...this.easing.keys()]) {
      if (this.indexOfKey(key) < 0) this.easing.delete(key);
    }
  }

  seedMeasurements(measurements: readonly TranscriptVirtualMeasurement[] | undefined): void {
    if (!measurements || measurements.length === 0) return;
    for (const item of measurements) {
      if (Number.isFinite(item.size) && item.size >= 0) {
        this.measured.set(item.key, item.size);
      }
    }
    this.staleFrom(0);
  }

  invalidateEstimates(): void {
    this.staleFrom(0);
  }

  /** Clears cached measurements for rows not in `keepKeys` when pane width changes. */
  clearMeasuredExcept(keepKeys?: ReadonlySet<unknown>): void {
    if (!keepKeys || keepKeys.size === 0) {
      this.easing.clear();
      this.easingAt = null;
      if (this.measured.size > 0) {
        this.measured.clear();
        this.staleFrom(0);
      }
      return;
    }
    let removed = false;
    for (const key of [...this.measured.keys()]) {
      if (!keepKeys.has(key)) {
        this.measured.delete(key);
        if (this.easing.delete(key)) this.easingAt = null;
        removed = true;
      }
    }
    if (removed) this.staleFrom(0);
  }

  hasMeasured(key: unknown): boolean {
    return this.measured.has(key);
  }

  measuredSize(key: unknown): number | undefined {
    return this.measured.get(key);
  }

  setMeasuredSize(key: unknown, rawSize: number): boolean {
    const next = ceilRowHeight(rawSize);
    const prev = this.measured.get(key);
    if (prev !== undefined && Math.abs(prev - next) < 0.01) return false;
    if (prev !== undefined && Math.abs(prev - next) > 50) noteScrollJumpEvent('row-height', key, prev, next);
    this.measured.set(key, next);
    this.cachedMeasurements = null;
    const index = this.indexOfKey(key);
    if (index >= 0 && index < this.sizesFrom) this.sizes.set(index, next);
    return true;
  }

  /** Row `key` paints at `painted` px this frame and lands at `landing` px, which is kept as its measurement: only a
   *  change of `landing` moves the sums. Returns whether the row's size moved. */
  setEasingSize(key: unknown, landing: number, painted: number): boolean {
    const landed = this.setMeasuredSize(key, landing);
    const delta = ceilRowHeight(painted) - (this.measured.get(key) ?? 0);
    const previous = this.easing.get(key) ?? 0;
    if (Math.abs(previous - delta) < 0.01) return landed;
    if (Math.abs(delta) < 0.01) this.easing.delete(key);
    else this.easing.set(key, delta);
    this.easingAt = null;
    this.cachedMeasurements = null;
    return true;
  }

  /** Row `key` stops easing: its size is the one it lands at. */
  clearEasing(key: unknown): boolean {
    if (!this.easing.delete(key)) return false;
    this.easingAt = null;
    this.cachedMeasurements = null;
    return true;
  }

  private easingRows(): readonly { index: number; delta: number }[] {
    if (this.easingAt) return this.easingAt;
    const rows: { index: number; delta: number }[] = [];
    for (const [key, delta] of this.easing) {
      const index = this.indexOfKey(key);
      if (index >= 0) rows.push({ index, delta });
    }
    rows.sort((a, b) => a.index - b.index);
    this.easingAt = rows;
    return rows;
  }

  /** The top of row `index` (`count` for the end) as painted: the sizes above it, with each easing row above it at the
   *  size it paints. */
  private at(index: number): number {
    this.ensureSizes();
    let value = this.sizes.before(index);
    for (const row of this.easingRows()) {
      if (row.index >= index) break;
      value += row.delta;
    }
    return value;
  }

  indexOfKey(key: unknown, hint = -1): number {
    if (hint >= 0 && hint < this.rows.length && Object.is(this.rows[hint]?.key, key)) {
      return hint;
    }
    if (this.keyIndexDirty) {
      this.indexByKey.clear();
      for (let i = 0; i < this.rows.length; i += 1) {
        this.indexByKey.set(this.rows[i].key, i);
      }
      this.keyIndexDirty = false;
    }
    return this.indexByKey.get(key) ?? -1;
  }

  sizeAt(index: number): number {
    const row = this.rows[index];
    if (!row) return 0;
    this.ensureSizes();
    return this.sizes.get(index) + (this.easing.get(row.key) ?? 0);
  }

  /** Row `index`'s size once whatever eases in it has landed. */
  private landingSizeAt(index: number): number {
    const row = this.rows[index];
    if (!row) return 0;
    const known = this.measured.get(row.key);
    if (known !== undefined) return known;
    const est = this.estimateRow(index);
    return Number.isFinite(est) && est >= 0 ? est : TRANSCRIPT_ROW_ESTIMATE;
  }

  /** Takes the sizes of the rows from `sizesFrom` on. */
  private ensureSizes(): void {
    // Read before any estimate is taken: one that moves it while the rows are walked is seen on the next call.
    const epoch = this.estimateRow.epoch?.();
    if (epoch !== this.estimateEpoch) {
      this.estimateEpoch = epoch;
      this.staleFrom(0);
    }
    const n = this.rows.length;
    if (this.sizesFrom >= n && this.sizes.count === n) return;
    this.sizes.truncate(this.sizesFrom);
    while (this.sizes.count < n) this.sizes.push(this.landingSizeAt(this.sizes.count));
    this.sizesFrom = n;
    this.cachedMeasurements = null;
  }

  rowStart(index: number): number {
    return this.at(Math.max(0, Math.min(index, this.rows.length)));
  }

  rowEnd(index: number): number {
    return this.at(Math.max(0, Math.min(index + 1, this.rows.length)));
  }

  totalRowsHeight(): number {
    return this.at(this.rows.length);
  }

  totalExtent(bottomInset: number): number {
    return this.totalRowsHeight() + TRANSCRIPT_BOTTOM_SPACER + Math.max(0, bottomInset);
  }

  topSpacerHeight(mountStart: number): number {
    if (this.rows.length === 0 || mountStart <= 0) return 0;
    return this.at(Math.min(mountStart, this.rows.length));
  }

  bottomSpacerHeight(mountEnd: number, bottomInset: number): number {
    const tailPad = TRANSCRIPT_BOTTOM_SPACER + Math.max(0, bottomInset);
    const n = this.rows.length;
    if (n === 0) return tailPad;
    const total = this.at(n);
    if (mountEnd < 0) return total + tailPad;
    const after = Math.min(mountEnd + 1, n);
    return Math.max(0, total - this.at(after)) + tailPad;
  }

  /** First row index `0 .. n-1` whose bottom edge exceeds `y`. */
  findRowEndingAfter(y: number): number {
    const n = this.rows.length;
    if (n === 0) return -1;
    let low = 0;
    let high = n - 1;
    while (low < high) {
      const mid = (low + high) >> 1;
      if (this.at(mid + 1) <= y) low = mid + 1;
      else high = mid;
    }
    return low;
  }

  /** Last row index `0 .. n-1` whose top edge is strictly below `y`. */
  findRowStartingBefore(y: number, fromIndex = 0): number {
    const n = this.rows.length;
    if (n === 0) return -1;
    let low = Math.max(0, Math.min(fromIndex, n - 1));
    let high = n - 1;
    while (low < high) {
      const mid = (low + high + 1) >> 1;
      if (this.at(mid) < y) low = mid;
      else high = mid - 1;
    }
    return low;
  }

  getMeasurements(): TranscriptVirtualMeasurement[] {
    this.ensureSizes();
    if (this.cachedMeasurements) return this.cachedMeasurements;
    const n = this.rows.length;
    const items: TranscriptVirtualMeasurement[] = new Array(n);
    let start = 0;
    for (let i = 0; i < n; i += 1) {
      const size = this.sizeAt(i);
      items[i] = {
        key: this.rows[i].key,
        index: i,
        start,
        end: start + size,
        size,
      };
      start += size;
    }
    this.cachedMeasurements = items;
    return items;
  }

  takeSnapshot(): TranscriptVirtualMeasurement[] {
    if (this.measured.size === 0) return [];
    this.ensureSizes();
    const n = this.rows.length;
    const items: TranscriptVirtualMeasurement[] = [];
    let end = 0;
    for (let i = 0; i < n; i += 1) {
      const row = this.rows[i];
      const start = end;
      end += this.sizes.get(i);
      const size = this.measured.get(row.key);
      if (size === undefined) continue;
      items.push({
        key: row.key,
        index: i,
        start,
        end: start + size,
        size,
      });
    }
    return items;
  }

  /** Computes the contiguous mounted window `[start, end]`, visible range
   *  `[visibleStart, visibleEnd]`, and any out-of-window active pins. */
  computeWindow({
    scrollTop,
    scrollInset,
    viewportHeight,
    bottomInset,
    following,
    selectionPinned,
    activeIndexes,
    anchorIndex = -1,
    surfaceActive = true,
    previous,
    useHysteresis = false,
    overscanPx = viewportHeight,
    leastPx = Math.min(viewportHeight * 0.25, 240),
    overscanRows,
  }: {
    scrollTop: number;
    scrollInset: number;
    viewportHeight: number;
    bottomInset: number;
    following: boolean;
    selectionPinned: readonly number[];
    activeIndexes: readonly number[];
    anchorIndex?: number;
    surfaceActive?: boolean;
    previous?: FlowWindow | null;
    useHysteresis?: boolean;
    /** How far past the view rows are mounted, per side. */
    overscanPx?: number;
    /** With `useHysteresis`: how much of it may be left on a side before both are filled again. */
    leastPx?: number;
    /** Optional per-side row overscan override when `viewportHeight <= 0`. */
    overscanRows?: number;
  }): FlowWindow {
    const n = this.rows.length;
    if (n === 0) return EMPTY_FLOW_WINDOW;
    const at = (index: number): number => this.at(index);
    const last = n - 1;

    if (!surfaceActive) {
      const pinnedOutside = activeIndexes.filter((idx) => idx >= 0 && idx < n);
      return {
        start: -1,
        end: -1,
        visibleStart: -1,
        visibleEnd: -1,
        pinnedOutside,
      };
    }

    const total = at(n);
    const shownHeight = viewportHeight > 0 ? Math.max(1, viewportHeight - Math.max(0, bottomInset)) : 0;

    let visibleStart: number;
    let visibleEnd: number;
    let viewTop: number | undefined;
    let viewBottom: number | undefined;

    if (viewportHeight <= 0) {
      if (following) {
        visibleEnd = last;
        visibleStart = Math.max(0, n - TRANSCRIPT_VIRTUAL_OVERSCAN);
      } else {
        visibleStart = 0;
        visibleEnd = Math.min(last, TRANSCRIPT_VIRTUAL_OVERSCAN - 1);
      }
    } else if (following) {
      visibleEnd = last;
      viewTop = Math.max(0, total + TRANSCRIPT_BOTTOM_SPACER - shownHeight);
      visibleStart = this.findRowEndingAfter(viewTop);
    } else {
      viewTop = Math.max(0, scrollTop - scrollInset);
      viewBottom = viewTop + shownHeight;
      visibleStart = this.findRowEndingAfter(viewTop);
      visibleEnd = this.findRowStartingBefore(viewBottom, visibleStart);
    }

    let start: number;
    let end: number;
    if (viewportHeight > 0) {
      const firstStart = at(visibleStart) - Math.max(0, overscanPx);
      const lastEnd = at(visibleEnd + 1) + Math.max(0, overscanPx);
      start = visibleStart;
      while (start > 0 && at(start) > firstStart) start -= 1;
      end = visibleEnd;
      while (end < last && at(end + 1) < lastEnd) end += 1;
    } else {
      const count = overscanRows !== undefined ? Math.max(0, overscanRows) : TRANSCRIPT_VIRTUAL_OVERSCAN;
      start = Math.max(0, visibleStart - count);
      end = Math.min(last, visibleEnd + count);
    }

    // Keep text selection contiguously mounted in normal flow.
    for (const idx of selectionPinned) {
      if (idx >= 0 && idx < n) {
        if (idx < start) start = idx;
        if (idx > end) end = idx;
      }
    }
    if (anchorIndex >= 0 && anchorIndex < n) {
      if (anchorIndex < start) start = anchorIndex;
      if (anchorIndex > end) end = anchorIndex;
    }

    // Hysteresis: avoid re-mounting rows on tiny scroll deltas while the
    // previous window still provides comfortable margin around the visible slice,
    // while capping excess overscan so prepends/appends never grow the DOM unboundedly.
    if (
      useHysteresis &&
      previous &&
      previous.start >= 0 &&
      previous.end >= previous.start &&
      previous.end <= last &&
      previous.start <= visibleStart &&
      previous.end >= visibleEnd
    ) {
      const growth = Math.max(viewportHeight * GROWTH_VIEWS, GROWTH_PX);
      const maxMargin = Math.max(viewportHeight * 2.5, 1600, overscanPx + growth);
      const bounded = (margin: number, rows: number): boolean =>
        viewportHeight > 0 ? margin <= maxMargin : rows <= TRANSCRIPT_VIRTUAL_OVERSCAN * 3;
      const topMargin = at(visibleStart) - at(previous.start);
      const bottomMargin = at(previous.end + 1) - at(visibleEnd + 1);
      // What the next step has before it, from the view itself: the row it stands on may be tall.
      const topCovered = previous.start === 0 || (viewTop ?? at(visibleStart)) - at(previous.start) >= leastPx;
      const bottomCovered =
        previous.end === last || at(previous.end + 1) - (viewBottom ?? at(visibleEnd + 1)) >= leastPx;
      const topBounded = previous.start >= start || bounded(topMargin, visibleStart - previous.start);
      const bottomBounded = previous.end <= end || bounded(bottomMargin, previous.end - visibleEnd);
      const selectionCovered = selectionPinned.every(
        (idx) => idx < 0 || idx >= n || (idx >= previous.start && idx <= previous.end)
      );
      const anchorCovered =
        anchorIndex < 0 || anchorIndex >= n || (anchorIndex >= previous.start && anchorIndex <= previous.end);
      if (topCovered && bottomCovered && topBounded && bottomBounded && selectionCovered && anchorCovered) {
        start = previous.start;
        end = previous.end;
      }
    }

    const pinnedOutside: number[] = [];
    for (const idx of activeIndexes) {
      if (idx >= 0 && idx < n && (idx < start || idx > end)) {
        pinnedOutside.push(idx);
      }
    }

    return { start, end, visibleStart, visibleEnd, pinnedOutside };
  }
}
