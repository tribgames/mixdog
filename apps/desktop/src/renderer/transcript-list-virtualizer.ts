import {
  defaultRangeExtractor,
  elementScroll,
  observeElementRect,
  useVirtualizer,
  type VirtualItem,
  type VirtualizerOptions,
} from '@tanstack/react-virtual';
import { type MutableRefObject, type RefObject, useMemo, useRef } from 'react';
import { holdsWaitingAskUser } from './ask-user-record';
import { keptFrom } from './list-carry';
import { useTranscriptRowEstimates } from './transcript-list-estimates';
import { coreScrollState, SCROLL_END_THRESHOLD_PX, type TranscriptVirtualizer } from './transcript-list-geometry';
import { useProvisionalRowResize } from './transcript-list-provisional-resize';
import type { TouchScrollDeviation } from './transcript-list-touch-deviation';
import type { TranscriptRowSurface } from './transcript-row-estimates';
import type { TranscriptRowModel } from './transcript-rows';
import { logTranscriptScroll, transcriptScrollDiagnosticsEnabled } from './transcript-scroll-diagnostics';
import {
  TRANSCRIPT_BOTTOM_SPACER,
  TRANSCRIPT_MIN_ROW_PX,
  TRANSCRIPT_VIRTUAL_OVERSCAN,
} from './transcript-virtual-cache';

type TranscriptVirtualizerOptions = VirtualizerOptions<HTMLDivElement, HTMLDivElement>;

/** The rows mounted past the ones in view: on each side, those whose boxes lie within one viewport height of the view,
 *  so a page of scrolling lands on rows that are mounted whatever their heights (ten short rows are less than a page;
 *  ten long ones are several). Rows that take no room need no margin and would extend it without end: a side holds at
 *  most the rows that fit a viewport at the shortest row the list paints (TRANSCRIPT_MIN_ROW_PX). null before the
 *  viewport is measured: the list then mounts a count of rows (TRANSCRIPT_VIRTUAL_OVERSCAN). */
export function transcriptMountMargin(
  measurements: readonly Pick<VirtualItem, 'start' | 'end'>[],
  range: { startIndex: number; endIndex: number; count: number },
  viewportHeight: number
): { from: number; to: number } | null {
  const first = measurements[range.startIndex];
  const last = measurements[range.endIndex];
  if (viewportHeight <= 0 || !first || !last) return null;
  const most = Math.ceil(viewportHeight / TRANSCRIPT_MIN_ROW_PX);
  const end = Math.min(range.count, measurements.length) - 1;
  let from = range.startIndex;
  while (
    from > 0 &&
    range.startIndex - from < most &&
    (measurements[from]?.start ?? 0) > first.start - viewportHeight
  ) {
    from -= 1;
  }
  let to = range.endIndex;
  while (to < end && to - range.endIndex < most && (measurements[to]?.end ?? 0) < last.end + viewportHeight) to += 1;
  return { from, to };
}

export function useActiveRowIndexes(rows: readonly TranscriptRowModel[]) {
  const activeIndexesRef = useRef<number[]>([]);
  // Carried on from the rows before: the rows a frame left in place are not read again.
  const read = useRef<{ rows: readonly TranscriptRowModel[]; indexes: number[] } | null>(null);
  const activeIndexes = useMemo(() => {
    const prior = read.current;
    const kept = prior ? keptFrom(rows, prior.rows) : 0;
    const held: number[] = [];
    for (let at = 0; prior && at < prior.indexes.length && (prior.indexes[at] as number) < kept; at += 1) {
      held.push(prior.indexes[at] as number);
    }
    for (let index = kept; index < rows.length; index += 1) {
      const row = rows[index] as TranscriptRowModel;
      if (('active' in row && row.active) || (row._tag === 'ToolActivity' && row.items.some(holdsWaitingAskUser))) {
        held.push(index);
      }
    }
    read.current = { rows, indexes: held };
    return held;
  }, [rows]);
  activeIndexesRef.current = activeIndexes;
  return activeIndexesRef;
}

/** The transcript's virtual-core instance: its row-size model (learned
 *  estimates, provisional sizes for rows still parsing) and the options that
 *  bind it to the DOM — range pinning, end anchoring, direct pre-paint
 *  geometry commits, and the scroll offset observer/writer this list owns. */
export function useTranscriptVirtualizer({
  count,
  viewport,
  spacer,
  rowsRef,
  hasScrollGestureRef,
  resizePinned,
  selectionPinnedIndexes,
  activeIndexesRef,
  shouldAnchorBottom,
  initialMeasurements,
  requestEndPin,
  pinEndNow,
  bottomInset,
  noteScrollOffset,
  domTop,
  markProgrammaticScrollRef,
  deviation,
  surfaceRef,
}: {
  surfaceRef: MutableRefObject<TranscriptRowSurface>;
  count: number;
  viewport: RefObject<HTMLDivElement | null>;
  spacer: RefObject<HTMLDivElement | null>;
  rowsRef: MutableRefObject<readonly TranscriptRowModel[]>;
  hasScrollGestureRef: MutableRefObject<() => boolean>;
  resizePinned: MutableRefObject<number[]>;
  selectionPinnedIndexes: () => number[];
  activeIndexesRef: MutableRefObject<number[]>;
  shouldAnchorBottom: boolean;
  initialMeasurements: VirtualItem[] | undefined;
  requestEndPin: () => void;
  /** The end pin in the caller's task. */
  pinEndNow: () => void;
  /** What the dock floating over the viewport's bottom covers of it (transcript-list-dock-inset.ts). */
  bottomInset: MutableRefObject<number>;
  noteScrollOffset: MutableRefObject<(top: number) => void>;
  domTop: MutableRefObject<number | null>;
  markProgrammaticScrollRef: MutableRefObject<((top: number, intended?: number) => void) | undefined>;
  deviation: TouchScrollDeviation;
}) {
  const {
    timelineWidth,
    virtualizerRefForEstimates,
    endPinForEstimates,
    heldEstimates,
    fallbackEstimates,
    relearnFrame,
    estimateRow,
    measureRowSize,
    learnRowSize,
  } = useTranscriptRowEstimates({ rowsRef, viewport, hasScrollGestureRef, surfaceRef });
  const virtualizer = useVirtualizer<HTMLDivElement, HTMLDivElement>({
    count,
    getScrollElement: () => viewport.current,
    estimateSize: estimateRow,
    getItemKey: (index) => rowsRef.current[index]?.key ?? `row:${index}`,
    measureElement: measureRowSize,
    overscan: TRANSCRIPT_VIRTUAL_OVERSCAN,
    rangeExtractor: (range) => {
      const instance = virtualizerRefForEstimates.current;
      const margin = instance
        ? transcriptMountMargin(instance.measurementsCache, range, instance.scrollRect?.height ?? 0)
        : null;
      const indexes = margin
        ? Array.from({ length: margin.to - margin.from + 1 }, (_, offset) => margin.from + offset)
        : defaultRangeExtractor({ ...range, overscan: TRANSCRIPT_VIRTUAL_OVERSCAN });
      return [
        ...new Set([...resizePinned.current, ...selectionPinnedIndexes(), ...indexes, ...activeIndexesRef.current]),
      ]
        .filter((index) => index >= 0 && index < count)
        .sort((a, b) => a - b);
    },
    initialOffset: () => (shouldAnchorBottom ? Number.MAX_SAFE_INTEGER : 0),
    initialMeasurementsCache: initialMeasurements,
    // Reader intent wins immediately. Keeping end anchoring active inside the
    // 80px return band let a small upward wheel move get reversed by the next
    // append or row measurement even after the follow hook had detached.
    anchorTo: shouldAnchorBottom ? 'end' : 'start',
    followOnAppend: shouldAnchorBottom,
    // While the tail is owned, every append and measured-size delta is an
    // end pin. An 80px band lost tall rows in a short split and invited a
    // second scrollToEnd writer. Reader release flips followOnAppend off.
    scrollEndThreshold: SCROLL_END_THRESHOLD_PX,
    // The tail gap above the dock, which floats over the viewport's bottom:
    // what it covers belongs to the scroll content, so the dock changing
    // height never resizes the viewport (transcript-list-dock-inset.ts).
    paddingEnd: TRANSCRIPT_BOTTOM_SPACER + bottomInset.current,
    // React's async rerender lets the core move scrollTop pre-paint while rows
    // still paint at their previous position; direct DOM updates write row
    // positions inside the core transaction.
    directDomUpdates: true,
    // react-virtual's default flushSync reconciles the whole list inside the
    // scroll event.
    useFlushSync: false,
    // Transform mode gives each row its own compositor layer, which Chromium can
    // present from different scroll phases (a horizontal tear).
    directDomUpdatesMode: 'position',
    // The viewport and the rows share one geometry owner. Pin AFTER the core
    // accepts the new size of either axis, including its first observation. A
    // shown viewport resized is pinned in the same observer pass: a pin left for
    // later paints the frame between detached from the end. One coming out of
    // no size (its pane shown again, or first laid out) is the list's appearance,
    // which its reveal presents once its geometry holds: that pin is requested.
    observeElementRect: (instance, cb) =>
      observeElementRect(instance, (rect) => {
        const previous = instance.scrollRect;
        if (rect.width > 0) timelineWidth.current = rect.width;
        cb(rect);
        if (rect.height === previous?.height && rect.width === previous?.width) return;
        if (previous && previous.height > 0 && rect.height > 0) pinEndNow();
        else requestEndPin();
      }),
    observeElementOffset: observeTranscriptOffset(noteScrollOffset, domTop, deviation),
    scrollToFn: transcriptScrollTo({ viewport, spacer, domTop, markProgrammaticScrollRef, requestEndPin, deviation }),
  });
  if (!handedOver.has(virtualizer)) handOverIOSDeferral(virtualizer);
  const virtualizerRef = useRef(virtualizer);
  virtualizerRef.current = virtualizer;
  virtualizerRefForEstimates.current = virtualizer;
  // Wrapped before the resize patch captures resizeItem.
  const provisionalFrame = useProvisionalRowResize({ virtualizer, virtualizerRef, heldEstimates, fallbackEstimates });
  endPinForEstimates.current = pinEndNow;
  return { virtualizer, virtualizerRef, relearnFrame, provisionalFrame, learnRowSize };
}

const handedOver = new WeakSet<TranscriptVirtualizer>();

/** On iOS WebKit virtual-core defers scroll corrections into its own account
 *  and writes the sum once scrolling settles. This hands every correction to the
 *  list's scroll writer at once, as the core does off iOS. `applyScrollAdjustment`
 *  and `_iosDeferredAdjustment` are virtual-core 3.17.4 internals (pinned in
 *  package.json; transcript-ios-touch-hold.test.mjs fails if the core stops
 *  using them). */
export function handOverIOSDeferral(instance: TranscriptVirtualizer): void {
  handedOver.add(instance);
  const core = coreScrollState(instance) as ReturnType<typeof coreScrollState> & {
    getScrollOffset(): number;
    _scrollToOffset(offset: number, options: { adjustments?: number; behavior?: ScrollBehavior }): void;
    applyScrollAdjustment(delta: number, behavior?: ScrollBehavior): void;
  };
  core.applyScrollAdjustment = (delta, behavior) => {
    if (delta === 0) return;
    core.scrollAdjustments += delta;
    core._scrollToOffset(core.getScrollOffset(), { adjustments: core.scrollAdjustments, behavior });
    if (core.scrollOffset !== null) {
      core.scrollOffset += core.scrollAdjustments;
      core.scrollAdjustments = 0;
    }
  };
  // Only the prepend's anchor sync still reaches the account.
  Object.defineProperty(instance, '_iosDeferredAdjustment', {
    configurable: true,
    get: () => 0,
    set: (anchorDelta: number) => {
      if (!anchorDelta) return;
      core._scrollToOffset(core.getScrollOffset() - anchorDelta, { adjustments: anchorDelta });
    },
  });
}

/** virtual-core's own offset observer reports the offset its last scroll event
 *  read once scrolling idles, overwriting writes made in between; this idle
 *  report carries the offset as last observed or written. */
function observeTranscriptOffset(
  noteScrollOffset: MutableRefObject<(top: number) => void>,
  domTop: MutableRefObject<number | null>,
  deviation: TouchScrollDeviation
): TranscriptVirtualizerOptions['observeElementOffset'] {
  return (instance, cb) => {
    const element = instance.scrollElement;
    if (!element) return undefined;
    let idle = 0;
    const onScroll = () => {
      // A touch hold whose logical offset reached the real top lands first
      // (see transcript-list-touch-deviation), so this read sees the landed offset.
      deviation.landAtEdge();
      // The one offset read per scroll event. A correction held during a
      // wheel ramp or a touch fling shifts the rows, so the logical offset
      // carries it.
      const top = element.scrollTop + deviation.amount();
      noteScrollOffset.current(top);
      cb(top, true);
      window.clearTimeout(idle);
      idle = window.setTimeout(() => cb(domTop.current ?? top, false), instance.options.isScrollingResetDelay);
    };
    element.addEventListener('scroll', onScroll, { passive: true });
    return () => {
      element.removeEventListener('scroll', onScroll);
      window.clearTimeout(idle);
    };
  };
}

/** Grow the spacer before a programmatic write so Chrome cannot clamp the
 *  requested offset against the previous total height. */
function transcriptScrollTo({
  viewport,
  spacer,
  domTop,
  markProgrammaticScrollRef,
  requestEndPin,
  deviation,
}: {
  viewport: RefObject<HTMLDivElement | null>;
  spacer: RefObject<HTMLDivElement | null>;
  domTop: MutableRefObject<number | null>;
  markProgrammaticScrollRef: MutableRefObject<((top: number, intended?: number) => void) | undefined>;
  requestEndPin: () => void;
  deviation: TouchScrollDeviation;
}): TranscriptVirtualizerOptions['scrollToFn'] {
  return (offset, options, instance: TranscriptVirtualizer) => {
    if (instance.options.anchorTo === 'end' || instance.options.followOnAppend) {
      // Core measurements can request several opposing offsets while the
      // prompt/Goal/diff commit is still changing geometry. They share the
      // final native pin, never an intermediate elementScroll followed by
      // another corrective write.
      requestEndPin();
      return;
    }
    if (spacer.current) spacer.current.style.height = `${instance.getTotalSize()}px`;
    const intended = offset + (options?.adjustments ?? 0);
    // A measured-size correction during a wheel ramp or a touch scroll moves
    // the rows, never the native offset (see transcript-list-touch-deviation).
    // Navigation writes carry no adjustment and always land natively.
    if (options?.adjustments && options.behavior !== 'smooth' && deviation.hold(intended)) {
      coreScrollState(instance)._intendedScrollOffset = null;
      domTop.current = intended;
      if (transcriptScrollDiagnosticsEnabled()) {
        logTranscriptScroll('touch-hold', { offset, adjust: options.adjustments, held: deviation.amount() });
      }
      return;
    }
    deviation.drop();
    const diagnose = transcriptScrollDiagnosticsEnabled();
    const beforeCoreWrite = diagnose ? (viewport.current?.scrollTop ?? 0) : 0;
    elementScroll(offset, options, instance);
    if (diagnose) {
      logTranscriptScroll('core-scroll', {
        offset,
        adjust: options?.adjustments ?? 0,
        from: beforeCoreWrite,
        to: viewport.current?.scrollTop ?? 0,
      });
    }
    const element = viewport.current;
    // The write above already laid out; this read is free.
    const landed = element ? element.scrollTop : intended;
    domTop.current = landed;
    markProgrammaticScrollRef.current?.(landed, intended);
  };
}
