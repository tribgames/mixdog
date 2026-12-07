import { ceilRowHeight, type TranscriptVirtualizer } from './transcript-list-geometry';

type HeldShrinkHost = Pick<
  TranscriptVirtualizer,
  'elementsCache' | 'itemSizeCache' | 'measurementsCache' | 'options' | 'indexFromElement' | 'getTotalSize'
>;

/** Maximum duration a streaming row's shrink is held without an active pending
 *  markdown parse so stale whitespace never accumulates across a whole stream. */
export const HELD_SHRINK_WINDOW_MS = 350;

const PENDING_SELECTOR = '[data-transcript-pending]';
const ROW_CONTENT = 'transcript-virtual-row-content';

/** Whether a mounted row element holds a reply that is still streaming. */
export function rowIsStreaming(element: Element | undefined): boolean {
  return Boolean(element?.isConnected && element.querySelector('.message.streaming'));
}

/** Whether a mounted row element currently has a markdown body awaiting async parse. */
function rowIsReparsing(element: Element | undefined): boolean {
  if (!element?.isConnected) return false;
  if (typeof element.querySelectorAll === 'function') {
    for (const marker of element.querySelectorAll(PENDING_SELECTOR)) {
      if (!marker.parentElement?.classList.contains(ROW_CONTENT)) return true;
    }
    return false;
  }
  return Boolean(element.querySelector?.(PENDING_SELECTOR));
}

type LiveElementMeasurement = { kind: 'size'; size: number } | { kind: 'hidden' } | { kind: 'unavailable' };

/** Current laid-out height of a connected row element, distinguishing a hidden
 *  pane (`0 × 0` box) from an intentional collapse (`width > 0`) and from a
 *  detached or unmocked element. */
function readLiveElementHeight(element: Element | undefined): LiveElementMeasurement {
  if (!element?.isConnected || typeof element.getBoundingClientRect !== 'function') {
    return { kind: 'unavailable' };
  }
  const rect = element.getBoundingClientRect();
  const height = Number(rect?.height);
  if (!Number.isFinite(height)) return { kind: 'unavailable' };
  if (height > 0) return { kind: 'size', size: ceilRowHeight(height) };
  const width = Number(rect?.width);
  if (Number.isFinite(width) && width > 0) {
    return rowIsReparsing(element) ? { kind: 'hidden' } : { kind: 'size', size: 0 };
  }
  return { kind: 'hidden' };
}

/** Holds a followed streaming row's dip below its measured slot only during an
 *  active markdown-reparse window; its live box size lands through `settle`. */
export function createHeldRowShrinks(now: () => number = () => Date.now()) {
  /** Held row key → its latest observed size, when the hold started, and whether a pending parse held it. */
  const latest = new Map<unknown, { size: number; heldAt: number; sawReparsing: boolean }>();
  /** Row key → the observed size its cached slot was last set from. */
  const real = new Map<unknown, number>();
  // A size being landed by settle() goes straight through the resize path.
  let landing = false;
  /** While follow is held at the end (a selection, the scrollbar thumb): the total size the rows must keep for the
   *  extent to reach the view's bottom, under which the browser would clamp the view down. Null when nothing holds
   *  the end. */
  let endFloor: (() => number) | null = null;
  /** How far the rows may still shrink, read from the sizes as applied so far: shrinks landed earlier in the same
   *  batch count before any render writes them out. */
  const endRoom = (host: HeldShrinkHost, floor: () => number) => host.getTotalSize() - floor();
  /** While the end is held: whether row `key` shrinking from `previous` to `size` would take the rows under the
   *  view's bottom, whatever set `previous` (a measurement or an estimate). Such a size is recorded and lands once the
   *  rows have room for it or the hold ends. */
  const holdUnderEnd = (host: HeldShrinkHost, key: unknown, size: number, previous: number | undefined) => {
    if (!endFloor) return false;
    if (landing || previous === undefined || size >= previous || previous - size <= endRoom(host, endFloor)) {
      latest.delete(key);
      return false;
    }
    const prior = latest.get(key);
    latest.set(key, { size, heldAt: prior?.heldAt ?? now(), sawReparsing: prior?.sawReparsing ?? false });
    return true;
  };
  const elementOf = (host: HeldShrinkHost, key: unknown) => host.elementsCache.get(key as never);
  const holdWindowOpen = (
    host: HeldShrinkHost,
    key: unknown,
    entry: { heldAt: number; sawReparsing: boolean },
    currentNow: number
  ): boolean => {
    const element = elementOf(host, key);
    if (!rowIsStreaming(element)) return false;
    if (rowIsReparsing(element)) {
      entry.sawReparsing = true;
      return true;
    }
    // Settle immediately once a pending markdown parse completes instead of
    // waiting out the timer.
    if (entry.sawReparsing) return false;
    return currentNow - entry.heldAt < HELD_SHRINK_WINDOW_MS;
  };
  return {
    get size() {
      return latest.size;
    },
    /** Follow is held at the end (`floor` reads the total size the view's bottom needs), or is no longer (null). */
    holdEnd(floor: (() => number) | null) {
      endFloor = floor;
    },
    holdUnderEnd,
    /** Whether `size` is a followed streaming row's dip within an active
     *  markdown-reparse window, or, while the end is held, a shrink from
     *  `previous` (the row's slot, measured or estimated) the rows have no
     *  room for (`holdUnderEnd`). A held size is recorded instead of applied;
     *  any other size or an expired window ends the row's hold. */
    hold(host: HeldShrinkHost, key: unknown, size: number, previous?: number): boolean {
      if (endFloor) return holdUnderEnd(host, key, size, previous ?? host.itemSizeCache.get(key as never));
      const slot = host.itemSizeCache.get(key as never);
      if (landing || slot === undefined || real.get(key) !== slot || size >= slot) {
        latest.delete(key);
        return false;
      }
      const currentNow = now();
      const prior = latest.get(key);
      const heldAt = prior?.heldAt ?? currentNow;
      if (host.options.anchorTo !== 'end') {
        latest.delete(key);
        return false;
      }
      const probe = { heldAt, sawReparsing: prior?.sawReparsing ?? false };
      if (!holdWindowOpen(host, key, probe, currentNow)) {
        latest.delete(key);
        return false;
      }
      latest.set(key, { size, heldAt, sawReparsing: probe.sawReparsing });
      return true;
    },
    /** Milliseconds until the earliest timer-bounded hold window expires (0 if
     *  already expired, null if no holds are waiting on the timer — e.g. only
     *  held by an active pending markdown parse marker). */
    nextExpiryMs(host?: HeldShrinkHost): number | null {
      // Held under the view, a shrink waits for the extent to grow or the end hold to end, not for a clock.
      if (latest.size === 0 || endFloor) return null;
      const currentNow = now();
      let soonest = Number.POSITIVE_INFINITY;
      for (const [key, entry] of latest) {
        const element = host ? elementOf(host, key) : undefined;
        const streaming = host ? rowIsStreaming(element) : true;
        const reparsing = host ? rowIsReparsing(element) : false;
        if (host && (!streaming || (entry.sawReparsing && !reparsing))) return 0;
        const remaining = HELD_SHRINK_WINDOW_MS - (currentNow - entry.heldAt);
        if (remaining <= 0 && host && streaming && reparsing) continue;
        if (remaining < soonest) soonest = remaining;
      }
      return soonest === Number.POSITIVE_INFINITY ? null : Math.max(0, soonest);
    },
    /** Connected streaming row elements currently held with a pending parse marker. */
    reparsingElements(host: HeldShrinkHost): Element[] {
      const elements: Element[] = [];
      for (const key of latest.keys()) {
        const element = elementOf(host, key);
        if (element && rowIsStreaming(element) && rowIsReparsing(element)) elements.push(element);
      }
      return elements;
    },
    /** Records, after the resize path applied observed `size`, whether the
     *  row's cached slot now is that measurement or a substituted estimate. */
    measured(host: HeldShrinkHost, key: unknown, size: number) {
      if (host.itemSizeCache.get(key as never) === size) real.set(key, size);
      else real.delete(key);
    },
    /** Lands every hold whose reparse window closed (`force`: every hold) at the
     *  connected element's current live box height (falling back to the last
     *  observed size if detached). A row that left the list drops its stale slot. */
    settle(host: HeldShrinkHost, resize: (index: number, size: number) => void, force = false) {
      if (latest.size === 0) return;
      const currentNow = now();
      for (const [key, entry] of [...latest]) {
        if (!force && host.options.anchorTo === 'end' && holdWindowOpen(host, key, entry, currentNow)) continue;
        latest.delete(key);
        const element = elementOf(host, key);
        const index = element?.isConnected
          ? host.indexFromElement(element)
          : host.measurementsCache.findIndex((item) => item.key === key);
        if (index < 0 || index >= host.options.count || host.measurementsCache[index]?.key !== key) {
          host.itemSizeCache.delete(key as never);
          real.delete(key);
          continue;
        }
        const live = readLiveElementHeight(element);
        if (live.kind === 'hidden') continue;
        const nextSize = live.kind === 'size' ? live.size : entry.size;
        const slot = host.itemSizeCache.get(key as never);
        if (live.kind === 'size' && slot === nextSize) {
          real.set(key, nextSize);
          continue;
        }
        const from = slot ?? host.measurementsCache[index]?.size;
        if (!force && endFloor && from !== undefined && from - nextSize > endRoom(host, endFloor)) {
          latest.set(key, entry);
          continue;
        }
        landing = true;
        try {
          resize(index, nextSize);
        } finally {
          landing = false;
        }
      }
    },
  };
}

export type HeldRowShrinks = ReturnType<typeof createHeldRowShrinks>;
