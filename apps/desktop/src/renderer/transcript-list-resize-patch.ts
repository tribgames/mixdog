import type { MutableRefObject } from 'react';
import { useCallback, useEffect, useLayoutEffect, useRef } from 'react';
import { takeParkedGrowthAbove } from './markdown-block-parking';
import { isActiveResize, onActiveResizeEnd } from './resize-gesture';
import type { createTranscriptEndPin } from './transcript-end-pin';
import { createHeldRowShrinks, type HeldRowShrinks } from './transcript-list-held-shrinks';
import {
  captureReadingAnchor,
  ceilRowHeight,
  rememberRowHeight,
  coreScrollState,
  runOrBatchEndPin,
  shouldDeferTranscriptScrollAdjustment,
  type TranscriptVirtualizer,
  viewportSize,
} from './transcript-list-geometry';
import { holdsReaderTop } from './transcript-list-reader-place';
import { resolveMutationObserver } from './transcript-list-provisional-resize';
import type { useReadingAnchor } from './transcript-list-reading-anchor';
import type { TranscriptRowModel } from './transcript-rows';
import { logTranscriptScroll, transcriptScrollDiagnosticsEnabled } from './transcript-scroll-diagnostics';
import { useSurfaceActive } from './surface-activity';

type ReadingAnchorState = ReturnType<typeof useReadingAnchor>;

type TranscriptWidthSyncOptions = { dockInset?: boolean };

/** Every mounted transcript's width re-measure (see useTranscriptWidthSync). */
const transcriptWidthSyncs = new Set<(options?: TranscriptWidthSyncOptions) => void>();

/** Re-measures, in the caller's task, every mounted transcript whose viewport
 *  width changed (and optionally forces a pre-paint dock inset check). */
export function syncTranscriptWidths(options?: TranscriptWidthSyncOptions): void {
  for (const sync of transcriptWidthSyncs) sync(options);
}

/** Adds one list's re-measure to syncTranscriptWidths; returns its removal. */
export function registerTranscriptWidthSync(sync: (options?: TranscriptWidthSyncOptions) => void): () => void {
  transcriptWidthSyncs.add(sync);
  return () => {
    transcriptWidthSyncs.delete(sync);
  };
}

/** Runs `sync` whenever the box of `viewport` is laid out at another size (the sync itself passes over a size whose
 *  width it already holds); returns the end of the watch. */
export function observeTranscriptWidth(viewport: Element | null, sync: () => void): () => void {
  if (!viewport || typeof ResizeObserver !== 'function') return () => {};
  let deferred = false;
  const observer = new ResizeObserver(() => {
    if (isActiveResize()) {
      deferred = true;
      return;
    }
    sync();
  });
  const stopResizeWatch = onActiveResizeEnd(() => {
    if (!deferred) return;
    deferred = false;
    sync();
  });
  observer.observe(viewport);
  return () => {
    stopResizeWatch();
    observer.disconnect();
  };
}

/** The width-change re-measure of one list: every mounted row is read in one
 *  layout pass at the new width and applied without per-row scroll
 *  compensation; the end pin (following) or the reading anchor (a reader away
 *  from the end) then sets the offset in the same write. */
export function createTranscriptWidthSync({
  getViewport,
  getSpacer,
  getVirtualizer,
  rows,
  scrollInset,
  indexForPendingKey,
  pendingResizes,
  baseResizeItem,
  suppressAdjustment,
  endPin,
  anchorHold,
  readingAnchorHeld,
  restoreReadingAnchor,
  syncDockInset,
}: {
  getViewport(): HTMLElement | null;
  getSpacer(): HTMLElement | null;
  getVirtualizer(): TranscriptVirtualizer;
  rows(): readonly TranscriptRowModel[];
  scrollInset(): number;
  indexForPendingKey(key: unknown, hint: number): number;
  pendingResizes: { current: Map<unknown, { index: number; size: number }> };
  baseResizeItem: { current: ((index: number, size: number) => void) | null };
  /** True while the batch applies: the core must not compensate each row. */
  suppressAdjustment: { current: boolean };
  /** Pins in the caller's task: a width change lands the end in the pass that saw it. */
  endPin: { now(): void };
  anchorHold: ReadingAnchorState['anchorHold'];
  readingAnchorHeld?: () => boolean;
  restoreReadingAnchor(landing?: boolean): void;
  /** Re-measures the floating composer dock inset in the same pass. */
  syncDockInset?: () => boolean;
}): (options?: TranscriptWidthSyncOptions) => void {
  let syncedWidth = 0;
  let syncedSpacerWidth = 0;
  return (options) => {
    const element = getViewport();
    const spacer = getSpacer();
    const apply = baseResizeItem.current;
    if (!element?.isConnected || !spacer || !apply) return;
    const instance = getVirtualizer();
    if (!syncedWidth) syncedWidth = Math.round(instance.scrollRect?.width ?? 0);
    const width = Math.round(element.offsetWidth);
    const spacerWidth = Math.round(spacer.offsetWidth);
    // A list its virtualizer has not laid out yet lays its rows and the dock's inset out at the widths it has now.
    if (!syncedWidth) {
      syncedWidth = width;
      syncedSpacerWidth = spacerWidth;
      return;
    }
    if (width === syncedWidth && spacerWidth === syncedSpacerWidth) {
      if (options?.dockInset && syncDockInset?.()) {
        const following = instance.options.anchorTo === 'end' || instance.options.followOnAppend;
        if (following) endPin.now();
        else if (readingAnchorHeld?.()) restoreReadingAnchor(true);
      }
      return;
    }
    syncedWidth = width;
    syncedSpacerWidth = spacerWidth;
    if (width <= 0) return;
    const following = instance.options.anchorTo === 'end' || instance.options.followOnAppend;
    const current = rows();
    const anchor = following ? null : captureReadingAnchor(instance, current, current, scrollInset());
    const insetChanged = syncDockInset?.() ?? false;
    const mounted = [...spacer.children].filter(
      (row): row is HTMLElement => row instanceof HTMLElement && row.dataset.timelineKey !== undefined
    );
    const sizes = mounted.map((row) => rememberRowHeight(row, ceilRowHeight(row.getBoundingClientRect().height)));
    let changed = false;
    suppressAdjustment.current = true;
    try {
      mounted.forEach((row, position) => {
        const size = sizes[position] ?? 0;
        const at = indexForPendingKey(row.dataset.timelineKey, Number(row.dataset.index));
        if (size <= 0 || at < 0) return;
        const key = instance.options.getItemKey(at);
        pendingResizes.current.delete(key);
        if (instance.itemSizeCache.get(key) === size) return;
        apply(at, size);
        changed = true;
      });
    } finally {
      suppressAdjustment.current = false;
    }
    if (!changed && !insetChanged) return;
    if (following) {
      endPin.now();
      return;
    }
    if (!anchor) return;
    anchorHold.current = { ...anchor, start: null };
    restoreReadingAnchor(true);
  };
}

/** Keeps the rows on screen in the rendered range for two frames: a row that
 *  changed size by more than a viewport (a rewrap) must never unmount the
 *  rows the reader is looking at. */
function pinVisibleRows(
  viewport: HTMLElement,
  pinned: MutableRefObject<number[]>,
  pinFrame: MutableRefObject<number>
): void {
  const view = viewport.getBoundingClientRect();
  pinned.current = [...viewport.querySelectorAll<HTMLElement>('.transcript-virtual-row')]
    .filter((row) => {
      const rect = row.getBoundingClientRect();
      return rect.bottom > view.top && rect.top < view.bottom;
    })
    .map((row) => Number(row.dataset.index))
    .filter(Number.isFinite);
  if (pinFrame.current) window.cancelAnimationFrame(pinFrame.current);
  pinFrame.current = window.requestAnimationFrame(() => {
    pinFrame.current = window.requestAnimationFrame(() => {
      pinFrame.current = 0;
      pinned.current = [];
    });
  });
}

/** Registers the list's width re-measure for window resizes and shell width
 *  commits; returns the flag that is set while the batch applies (the core
 *  must not compensate each row). An off-screen transcript is not laid out,
 *  so it re-measures once, in the commit that shows it again. */
function useWidthSyncRegistration({
  virtualizer,
  viewport,
  spacer,
  rowsRef,
  scrollInset,
  endPin,
  pendingResizes,
  baseResizeItem,
  anchorHold,
  readingAnchorHeld,
  indexForPendingKey,
  restoreReadingAnchor,
  syncDockInset,
}: {
  virtualizer: TranscriptVirtualizer;
  viewport: { readonly current: HTMLDivElement | null };
  spacer: { readonly current: HTMLDivElement | null };
  rowsRef: { readonly current: readonly TranscriptRowModel[] };
  scrollInset: { readonly current: number };
  endPin: ReturnType<typeof createTranscriptEndPin>;
  pendingResizes: MutableRefObject<Map<unknown, { index: number; size: number }>>;
  baseResizeItem: MutableRefObject<((index: number, size: number) => void) | null>;
  anchorHold: ReadingAnchorState['anchorHold'];
  readingAnchorHeld: ReadingAnchorState['readingAnchorHeld'];
  indexForPendingKey: (key: unknown, hint: number) => number;
  restoreReadingAnchor: ReadingAnchorState['restoreReadingAnchor'];
  syncDockInset?: () => boolean;
}) {
  const widthSyncing = useRef(false);
  const latest = useRef({
    virtualizer,
    endPin,
    indexForPendingKey,
    readingAnchorHeld,
    restoreReadingAnchor,
    syncDockInset,
  });
  latest.current = {
    virtualizer,
    endPin,
    indexForPendingKey,
    readingAnchorHeld,
    restoreReadingAnchor,
    syncDockInset,
  };
  const widthSync = useRef<ReturnType<typeof createTranscriptWidthSync> | null>(null);
  widthSync.current ??= createTranscriptWidthSync({
    getViewport: () => viewport.current,
    getSpacer: () => spacer.current,
    getVirtualizer: () => latest.current.virtualizer,
    rows: () => rowsRef.current,
    scrollInset: () => scrollInset.current,
    indexForPendingKey: (key, hint) => latest.current.indexForPendingKey(key, hint),
    pendingResizes,
    baseResizeItem,
    suppressAdjustment: widthSyncing,
    endPin: { now: () => latest.current.endPin.now() },
    anchorHold,
    readingAnchorHeld: () => latest.current.readingAnchorHeld(),
    restoreReadingAnchor: (landing) => latest.current.restoreReadingAnchor(landing),
    syncDockInset: () => latest.current.syncDockInset?.() ?? false,
  });
  const surfaceActive = useSurfaceActive();
  // The viewport's element is set after the commit that mounts the list ran its effects: the render after it sees it.
  const element = viewport.current;
  useLayoutEffect(() => {
    if (!surfaceActive) return undefined;
    const sync = (options?: TranscriptWidthSyncOptions) => widthSync.current?.(options);
    const syncOnResize = () => widthSync.current?.();
    const unregister = registerTranscriptWidthSync(sync);
    window.addEventListener('resize', syncOnResize);
    // Whatever changes the list's width (the sidebar, a split's divider, a panel beside it) is seen on the viewport's
    // own box, in the frame that lays it out: every width change goes through the one pass.
    const unobserve = observeTranscriptWidth(element, syncOnResize);
    return () => {
      unregister();
      unobserve();
      window.removeEventListener('resize', syncOnResize);
    };
  }, [surfaceActive, element]);
  const shownBefore = useRef(surfaceActive);
  useLayoutEffect(() => {
    const returning = surfaceActive && !shownBefore.current;
    shownBefore.current = surfaceActive;
    if (returning) widthSync.current?.();
  }, [surfaceActive]);
  return widthSyncing;
}

/** Decides whether the core compensates the reader's offset for a row's size
 *  change. The end-anchor total-size delta bypasses it by design: upstream
 *  virtual-core has no hook to hold that write, only its own isScrolling
 *  deferral guards the bottom pin. */
function createScrollAdjustmentRule({
  widthSyncing,
  pendingAnchor,
  anchorHold,
  readingAnchorHeld,
  applyingDeferred,
  visibleTop,
}: {
  widthSyncing: MutableRefObject<boolean>;
  pendingAnchor: ReadingAnchorState['pendingAnchor'];
  anchorHold: ReadingAnchorState['anchorHold'];
  readingAnchorHeld: ReadingAnchorState['readingAnchorHeld'];
  applyingDeferred: MutableRefObject<boolean>;
  visibleTop: (instance: TranscriptVirtualizer) => number;
}): TranscriptVirtualizer['shouldAdjustScrollPositionOnItemSizeChange'] {
  return (item, _delta, instance) => {
    const grownAbove = takeParkedGrowthAbove(instance.elementsCache.get(item.key));
    if (widthSyncing.current) return false;
    if (instance.options.anchorTo !== 'end') {
      if (pendingAnchor.current) return false;
      if (readingAnchorHeld() && item.index < (anchorHold.current?.index ?? -1)) return false;
    }
    if (applyingDeferred.current) return true;
    if (grownAbove !== 0 && instance.options.anchorTo !== 'end') {
      (coreScrollState(instance) as unknown as { applyScrollAdjustment(delta: number): void }).applyScrollAdjustment(
        grownAbove
      );
      return false;
    }
    const top = visibleTop(instance);
    if (instance.options.anchorTo !== 'end' && holdsReaderTop(instance, item, top)) return false;
    if (item.end <= top) return true;
    return item.start < top && !instance.itemSizeCache.has(item.key);
  };
}

/** Patches the virtualizer instance's resize path and scroll-compensation
 *  predicate with this list's deferral, reading-anchor and end-pin rules. */
export function useVirtualizerResizePatch({
  virtualizer,
  viewport,
  hasScrollGestureRef,
  visibleTop,
  maxScrollTop,
  endPin,
  resizePinned,
  resizePinFrame,
  pendingResizes,
  baseResizeItem,
  applyingDeferred,
  scheduleResizeFlush,
  pendingAnchor,
  anchorHold,
  readingAnchorHeld,
  queueAnchorRestore,
  spacer,
  rowsRef,
  scrollInset,
  indexForPendingKey,
  restoreReadingAnchor,
  syncDockInset,
}: {
  virtualizer: TranscriptVirtualizer;
  viewport: { readonly current: HTMLDivElement | null };
  hasScrollGestureRef: MutableRefObject<() => boolean>;
  visibleTop: (instance: TranscriptVirtualizer) => number;
  maxScrollTop: () => number;
  endPin: ReturnType<typeof createTranscriptEndPin>;
  resizePinned: MutableRefObject<number[]>;
  resizePinFrame: MutableRefObject<number>;
  pendingResizes: MutableRefObject<Map<unknown, { index: number; size: number }>>;
  baseResizeItem: MutableRefObject<((index: number, size: number) => void) | null>;
  applyingDeferred: MutableRefObject<boolean>;
  scheduleResizeFlush: () => void;
  pendingAnchor: ReadingAnchorState['pendingAnchor'];
  anchorHold: ReadingAnchorState['anchorHold'];
  readingAnchorHeld: ReadingAnchorState['readingAnchorHeld'];
  queueAnchorRestore: ReadingAnchorState['queueAnchorRestore'];
  spacer: { readonly current: HTMLDivElement | null };
  rowsRef: { readonly current: readonly TranscriptRowModel[] };
  scrollInset: { readonly current: number };
  indexForPendingKey: (key: unknown, hint: number) => number;
  restoreReadingAnchor: ReadingAnchorState['restoreReadingAnchor'];
  syncDockInset?: () => boolean;
}) {
  const widthSyncing = useWidthSyncRegistration({
    virtualizer,
    viewport,
    spacer,
    rowsRef,
    scrollInset,
    endPin,
    pendingResizes,
    baseResizeItem,
    anchorHold,
    readingAnchorHeld,
    indexForPendingKey,
    restoreReadingAnchor,
    syncDockInset,
  });
  const patchedVirtualizer = useRef<TranscriptVirtualizer | null>(null);
  const heldShrinks = useRef<HeldRowShrinks | null>(null);
  heldShrinks.current ??= createHeldRowShrinks();
  const held = heldShrinks.current;
  const heldTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const heldObserver = useRef<MutationObserver | null>(null);
  const heldObserved = useRef<Element[]>([]);
  const clearHeldTimer = useCallback(() => {
    if (heldTimer.current !== null) {
      clearTimeout(heldTimer.current);
      heldTimer.current = null;
    }
  }, []);
  const clearHeldObserver = useCallback(() => {
    heldObserver.current?.disconnect();
    heldObserver.current = null;
    heldObserved.current = [];
  }, []);
  const clearHeldWatchers = useCallback(() => {
    clearHeldTimer();
    clearHeldObserver();
  }, [clearHeldTimer, clearHeldObserver]);
  const scheduleHeldSettle = useCallback(() => {
    const instance = patchedVirtualizer.current;
    const Observer = resolveMutationObserver();
    const reparsing = instance && Observer ? held.reparsingElements(instance) : [];
    const sameObserved =
      reparsing.length === heldObserved.current.length &&
      reparsing.every((element, index) => element === heldObserved.current[index]);
    if (!sameObserved) {
      clearHeldObserver();
      if (reparsing.length > 0 && Observer) {
        const observer = new Observer(() => {
          const current = patchedVirtualizer.current;
          if (!current) return;
          held.settle(current, current.resizeItem);
          if (held.size === 0) clearHeldWatchers();
          else scheduleHeldSettle();
        });
        for (const element of reparsing) {
          observer.observe(element, {
            childList: true,
            subtree: true,
            attributes: true,
            attributeFilter: ['data-transcript-pending', 'class'],
          });
        }
        heldObserver.current = observer;
        heldObserved.current = reparsing;
      }
    }
    if (heldTimer.current !== null) return;
    const delay = held.nextExpiryMs(instance ?? undefined);
    if (delay === null) return;
    heldTimer.current = setTimeout(
      () => {
        heldTimer.current = null;
        const current = patchedVirtualizer.current;
        if (!current) return;
        held.settle(current, current.resizeItem);
        if (held.size === 0) clearHeldWatchers();
        else scheduleHeldSettle();
      },
      Math.max(16, delay)
    );
  }, [held, clearHeldObserver, clearHeldWatchers]);
  const settleHeldShrinks = useCallback(
    (force = false) => {
      const instance = patchedVirtualizer.current;
      if (instance) held.settle(instance, instance.resizeItem, force);
      if (held.size === 0) clearHeldWatchers();
      else scheduleHeldSettle();
    },
    [held, clearHeldWatchers, scheduleHeldSettle]
  );
  /** Follow held at the end (`held`): no shrink lands that would drop the scroll extent under the view, where the
   *  browser clamps the offset and every row on screen moves; they land as the extent grows or the hold ends. */
  const holdEndExtent = useCallback(
    (holding: boolean) => {
      held.holdEnd(
        holding
          ? () => {
              const element = viewport.current;
              const instance = patchedVirtualizer.current;
              return element && instance ? element.scrollTop + viewportSize(instance) - scrollInset.current : 0;
            }
          : null
      );
    },
    [held, scrollInset, viewport]
  );
  useLayoutEffect(() => {
    settleHeldShrinks();
  });
  useEffect(() => clearHeldWatchers, [clearHeldWatchers]);
  if (patchedVirtualizer.current !== virtualizer) {
    patchedVirtualizer.current = virtualizer;
    const resizeItem = virtualizer.resizeItem;
    // The sizes applied past the patch's own rules (a width re-measure, a deferred flush, a landing) still keep a
    // held end's rows reaching the view's bottom.
    baseResizeItem.current = (index, size) => {
      const measured = virtualizer.measurementsCache[index];
      const previous = measured ? (virtualizer.itemSizeCache.get(measured.key) ?? measured.size) : undefined;
      if (measured && held.holdUnderEnd(virtualizer, measured.key, size, previous)) {
        scheduleHeldSettle();
        return;
      }
      resizeItem(index, size);
    };
    virtualizer.scrollToEnd = () => {
      endPin.request();
    };
    (virtualizer as unknown as { getMaxScrollOffset(): number }).getMaxScrollOffset = maxScrollTop;
    virtualizer.resizeItem = (index, size) => {
      const element = viewport.current;
      const measured = virtualizer.measurementsCache[index];
      const anchoredAbove = readingAnchorHeld() && index < (anchorHold.current?.index ?? -1);
      if (
        measured &&
        !anchoredAbove &&
        virtualizer.options.anchorTo !== 'end' &&
        shouldDeferTranscriptScrollAdjustment(hasScrollGestureRef.current()) &&
        // Above the reader at both sizes: a row whose old box still reached
        // into view is folding on screen and lands now, its top edge kept.
        Math.max(measured.end, measured.start + size) <= visibleTop(virtualizer)
      ) {
        pendingResizes.current.set(measured.key, { index, size });
        scheduleResizeFlush();
        return;
      }
      pendingResizes.current.delete(measured?.key ?? index);
      const previous = measured ? (virtualizer.itemSizeCache.get(measured.key) ?? measured.size) : undefined;
      if (measured && held.hold(virtualizer, measured.key, size, previous)) {
        if (transcriptScrollDiagnosticsEnabled() && virtualizer.options.anchorTo !== 'end') {
          logTranscriptScroll('end-held-shrink', { index, prev: previous ?? -1, next: size });
        }
        scheduleHeldSettle();
        return;
      }
      if (transcriptScrollDiagnosticsEnabled() && previous !== undefined && Math.abs(size - previous) >= 4) {
        logTranscriptScroll('row-resize', {
          index,
          prev: previous,
          next: size,
          delta: size - previous,
          above: measured ? measured.end <= visibleTop(virtualizer) : false,
          top: element ? element.scrollTop : -1,
        });
      }
      if (
        element &&
        virtualizer.options.anchorTo !== 'end' &&
        previous !== undefined &&
        Math.abs(size - previous) > viewportSize(virtualizer)
      ) {
        pinVisibleRows(element, resizePinned, resizePinFrame);
      }
      resizeItem(index, size);
      if (measured) held.measured(virtualizer, measured.key, size);
      if (held.size === 0) clearHeldWatchers();
      if (virtualizer.options.followOnAppend || virtualizer.options.anchorTo === 'end') {
        runOrBatchEndPin(virtualizer, () => endPin.now());
      } else if (anchoredAbove) {
        queueAnchorRestore();
      }
    };
  }
  virtualizer.shouldAdjustScrollPositionOnItemSizeChange = createScrollAdjustmentRule({
    widthSyncing,
    pendingAnchor,
    anchorHold,
    readingAnchorHeld,
    applyingDeferred,
    visibleTop,
  });
  return { settleHeldShrinks, holdEndExtent };
}
