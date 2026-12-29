import { type MutableRefObject, useCallback, useRef } from 'react';
import type { FlowWindow } from './transcript-flow-virtualizer';
import { easeHeight, type HeightMotionHost } from './transcript-height-motion';
import { ceilRowHeight } from './transcript-list-geometry';
import type { TranscriptRowModel } from './transcript-rows';

const HELD_SHRINK_WINDOW_MS = 350;

/** The floors streaming rows stand on while the list follows the end (TranscriptList.tsx): each row's tallest height
 *  so far, the dips held on it, the settle timer that lets them go, and the content boxes observed under them. */
export function useStreamingFloors({
  rowsRef,
  windowRef,
  rowElementsRef,
  rowObserverRef,
  followingRef,
  heldEndRef,
  motionHostRef,
}: {
  rowsRef: MutableRefObject<readonly TranscriptRowModel[]>;
  windowRef: MutableRefObject<FlowWindow>;
  rowElementsRef: MutableRefObject<Map<unknown, HTMLDivElement>>;
  rowObserverRef: MutableRefObject<ResizeObserver | null>;
  followingRef: MutableRefObject<boolean>;
  heldEndRef: MutableRefObject<boolean>;
  motionHostRef: MutableRefObject<HeightMotionHost | null>;
}) {
  const streamingPeaksRef = useRef(new Map<unknown, number>());
  // Each dip held: the floor it stands on and the height its content last laid out at under it.
  const streamingShrinkHoldsRef = useRef(
    new Map<unknown, { floor: number; content: number; heldAt: number; sawPending: boolean }>()
  );
  const streamingShrinkTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  // The content box of each row a streaming floor stands under, observed for the height it lays out at by itself.
  const streamingContentRef = useRef(new Map<unknown, Element>());
  // The live band the rows' last change took away: what a floor let go of in that change may stand on, once.
  const leavingBandRef = useRef<{ height: number } | null>(null);

  /** The rows changed, taking away a live band `height` px tall (0: none). A floor let go of in this change takes it in;
   *  one let go of later does not: it lasts until it is taken, the next change, or the frame after the one that lays
   *  this change out (where its resizes are read). */
  const armLeavingBand = useCallback((height: number, view: Window | null) => {
    const band = height > 0 ? { height } : null;
    leavingBandRef.current = band;
    if (!band || !view) return;
    view.requestAnimationFrame(() =>
      view.requestAnimationFrame(() => {
        if (leavingBandRef.current === band) leavingBandRef.current = null;
      })
    );
  }, []);

  const clearAllStreamingShrinkHolds = useCallback(() => {
    if (streamingShrinkTimerRef.current !== null) {
      clearTimeout(streamingShrinkTimerRef.current);
      streamingShrinkTimerRef.current = null;
    }
    for (const key of new Set([...streamingShrinkHoldsRef.current.keys(), ...streamingPeaksRef.current.keys()])) {
      const el = rowElementsRef.current.get(key);
      if (el?.style.minHeight) el.style.minHeight = '';
    }
    for (const content of streamingContentRef.current.values()) rowObserverRef.current?.unobserve(content);
    streamingContentRef.current.clear();
    streamingShrinkHoldsRef.current.clear();
    streamingPeaksRef.current.clear();
  }, [rowElementsRef, rowObserverRef]);

  /** Stops observing the content box watched for the streaming row of `key`. */
  const unwatchStreamingContent = useCallback(
    (key: unknown) => {
      const content = streamingContentRef.current.get(key);
      if (!content) return;
      rowObserverRef.current?.unobserve(content);
      streamingContentRef.current.delete(key);
    },
    [rowObserverRef]
  );

  /** Lets go of the floor a streaming row stands on. True when a hold had the row taller than its content. */
  const releaseStreamingFloor = useCallback(
    (key: unknown, el: HTMLElement | undefined): boolean => {
      streamingPeaksRef.current.delete(key);
      const held = streamingShrinkHoldsRef.current.delete(key);
      unwatchStreamingContent(key);
      if (!el?.style.minHeight) return false;
      el.style.minHeight = '';
      return held;
    },
    [unwatchStreamingContent]
  );

  /** Lets go of the floor of a row whose streaming has ended. A dip still held on it is let go of in one eased step (at
   *  once under reduced motion), not in a step in the commit that ends it: from the height the row stood at, the floor,
   *  with no more on it than the live band leaving in the same commit gives up (the footer taking the band's place), so
   *  the row never stands taller than the two of them did. */
  const releaseEndedFloor = useCallback(
    (key: unknown, el: HTMLElement): boolean => {
      const hold = streamingShrinkHoldsRef.current.get(key);
      const inner = el.firstElementChild;
      if (!hold || !(inner instanceof HTMLElement) || hold.floor - hold.content < 0.5) {
        return releaseStreamingFloor(key, el);
      }
      const content = inner.getBoundingClientRect().height;
      const band = leavingBandRef.current?.height ?? 0;
      leavingBandRef.current = null;
      const from = hold.floor + Math.min(Math.max(0, content - hold.content), band);
      releaseStreamingFloor(key, el);
      if (from - content >= 0.5) easeHeight(el, inner, { from, host: motionHostRef.current });
      return false;
    },
    [motionHostRef, releaseStreamingFloor]
  );

  /** The step over the text of the row `el` holds changed by `by` px: the floor it stands on goes with it. */
  const shiftStreamingFloor = useCallback((key: unknown, el: HTMLElement, by: number) => {
    const peak = streamingPeaksRef.current.get(key);
    if (peak === undefined) return;
    streamingPeaksRef.current.set(key, peak + by);
    const hold = streamingShrinkHoldsRef.current.get(key);
    if (hold) {
      hold.floor += by;
      hold.content += by;
    }
    const floor = Number.parseFloat(el.style.minHeight);
    if (floor) el.style.minHeight = `${floor + by}px`;
  }, []);

  /** Observes the content box of the streaming row `el` holds: the height it lays out at under the row's floor. */
  const watchStreamingContent = useCallback(
    (key: unknown, el: HTMLElement) => {
      const content = el.firstElementChild;
      const watched = streamingContentRef.current.get(key);
      if (watched === content) return;
      if (watched) rowObserverRef.current?.unobserve(watched);
      if (!content) {
        streamingContentRef.current.delete(key);
        return;
      }
      streamingContentRef.current.set(key, content);
      rowObserverRef.current?.observe(content);
    },
    [rowObserverRef]
  );

  const settleExpiredStreamingShrinksRef = useRef<() => void>(() => {});

  const scheduleStreamingShrinkSettle = useCallback(() => {
    if (streamingShrinkTimerRef.current !== null) {
      clearTimeout(streamingShrinkTimerRef.current);
      streamingShrinkTimerRef.current = null;
    }
    if (streamingShrinkHoldsRef.current.size === 0) return;
    const now = Date.now();
    let soonest = Number.POSITIVE_INFINITY;
    for (const [key, entry] of streamingShrinkHoldsRef.current) {
      const el = rowElementsRef.current.get(key);
      const pending = Boolean(el?.isConnected && el.querySelector('[data-transcript-pending]'));
      const streaming = Boolean(el?.isConnected && el.querySelector('.message.streaming'));
      if (!el?.isConnected || (!streaming && !pending) || (entry.sawPending && !pending)) {
        soonest = 0;
        break;
      }
      const remaining = HELD_SHRINK_WINDOW_MS - (now - entry.heldAt);
      if (remaining <= 0 && pending) continue;
      if (remaining < soonest) soonest = remaining;
    }
    if (!Number.isFinite(soonest)) return;
    streamingShrinkTimerRef.current = setTimeout(
      () => {
        streamingShrinkTimerRef.current = null;
        settleExpiredStreamingShrinksRef.current();
      },
      Math.max(0, Math.ceil(soonest))
    );
  }, [rowElementsRef]);

  // Holds brief streaming reflow dips (e.g. raw markdown fallback replaced by
  // shorter parsed AST, or streaming->final AST parse handoff) while following
  // so the timeline never bounces down and back up between consecutive chunks.
  // The row stands on a floor at its tallest height before any dip comes, so a dip never reaches a layout; the height
  // its content takes under the floor comes after layout, from its resize (`content`), or is read here when not given.
  // `settleLater`: a hold that has ended is let go by the settle timer, not here (a resize pass cannot take the row's
  // own change in the frame it makes it).
  const syncStreamingShrinkHold = useCallback(
    (key: unknown, el: HTMLDivElement, content?: number, settleLater = false): boolean => {
      if (!followingRef.current || heldEndRef.current || !el.isConnected) return releaseStreamingFloor(key, el);
      // The arriving row still clips its first line. Its natural height is not a floor until it lands.
      if (el.dataset.disclosureAnimating === 'true') return false;
      const pending = Boolean(el.querySelector('[data-transcript-pending]'));
      const streaming = Boolean(el.querySelector('.message.streaming'));
      if (!streaming && !(streamingPeaksRef.current.has(key) && pending)) return releaseEndedFloor(key, el);
      let height = content;
      if (height === undefined) {
        const inner = el.firstElementChild as HTMLElement | null;
        const naturalRect = (inner ?? el).getBoundingClientRect();
        if (naturalRect.width === 0 && naturalRect.height === 0) return false;
        height = naturalRect.height;
      }
      const natural = ceilRowHeight(height);
      if (natural <= 0) return false;
      watchStreamingContent(key, el);
      // The floor only rises with the content: it never makes the row taller than its content already is. A body still
      // to parse stands on the height the list holds for it instead (`[data-transcript-pending]` in the styles).
      const floor = Number.parseFloat(el.style.minHeight) || 0;
      const prevPeak = streamingPeaksRef.current.get(key) ?? 0;
      if (natural >= prevPeak) {
        streamingPeaksRef.current.set(key, natural);
        const released = streamingShrinkHoldsRef.current.delete(key);
        if (pending) el.style.minHeight = '';
        else if (height > floor) el.style.minHeight = `${height}px`;
        return released;
      }
      const now = Date.now();
      const existing = streamingShrinkHoldsRef.current.get(key);
      if (existing) {
        if (pending) existing.sawPending = true;
        existing.content = natural;
        const stillOpen =
          pending || (streaming && !existing.sawPending && now - existing.heldAt < HELD_SHRINK_WINDOW_MS);
        if (!stillOpen) {
          if (settleLater) {
            scheduleStreamingShrinkSettle();
            return false;
          }
          streamingShrinkHoldsRef.current.delete(key);
          streamingPeaksRef.current.set(key, natural);
          // The held dip is let go of in one eased step down to the content (at once under reduced motion).
          const inner = el.firstElementChild;
          if (inner instanceof HTMLElement) {
            el.style.minHeight = '';
            easeHeight(el, inner, { from: existing.floor, host: motionHostRef.current });
            return false;
          }
          el.style.minHeight = `${height}px`;
          return true;
        }
        const target = `${existing.floor}px`;
        if (el.style.minHeight !== target) {
          el.style.minHeight = target;
          return true;
        }
        return false;
      }
      // A dip: held on the floor that already stands, so nothing laid out moves.
      streamingShrinkHoldsRef.current.set(key, {
        floor: floor || prevPeak,
        content: natural,
        heldAt: now,
        sawPending: pending,
      });
      scheduleStreamingShrinkSettle();
      if (floor) return false;
      el.style.minHeight = `${prevPeak}px`;
      return true;
    },
    [
      followingRef,
      heldEndRef,
      motionHostRef,
      releaseEndedFloor,
      releaseStreamingFloor,
      scheduleStreamingShrinkSettle,
      watchStreamingContent,
    ]
  );

  // A reveal step's floors are settled without reading layout: only a floor whose row's own state has ended it (its
  // reply settled, or the parse it waited for landed) is let go, before the change is laid out, and a body gone to parse
  // stands on the height the list holds for it. Dips are held by the floor already, and the rows' sizes are taken from
  // the resize that lays them out. (A followed end is still pinned in the same pass, which reads the scroll extent.) True
  // when one was let go.
  const releaseEndedStreamingFloors = useCallback((): boolean => {
    let released = false;
    for (const key of [...streamingPeaksRef.current.keys()]) {
      const el = rowElementsRef.current.get(key);
      if (!el?.isConnected) {
        releaseStreamingFloor(key, el);
        released = true;
        continue;
      }
      const pending = Boolean(el.querySelector('[data-transcript-pending]'));
      const hold = streamingShrinkHoldsRef.current.get(key);
      if (hold && pending) hold.sawPending = true;
      if ((!pending && !el.querySelector('.message.streaming')) || (hold?.sawPending && !pending)) {
        releaseEndedFloor(key, el);
        released = true;
      } else if (pending && !hold && el.style.minHeight) {
        el.style.minHeight = '';
        released = true;
      }
    }
    return released;
  }, [releaseEndedFloor, releaseStreamingFloor, rowElementsRef]);

  const syncMountedStreamingShrinks = useCallback((): boolean => {
    const currentRows = rowsRef.current;
    const win = windowRef.current;
    let changed = false;
    const checked = new Set<unknown>();
    if (win.start >= 0 && win.end >= win.start) {
      for (let i = win.start; i <= win.end && i < currentRows.length; i += 1) {
        const row = currentRows[i];
        if (!row) continue;
        if ((row._tag === 'AssistantPart' && row.live) || streamingPeaksRef.current.has(row.key)) {
          checked.add(row.key);
          const el = rowElementsRef.current.get(row.key);
          if (el && syncStreamingShrinkHold(row.key, el)) changed = true;
        }
      }
    }
    for (const key of [...streamingPeaksRef.current.keys()]) {
      if (checked.has(key)) continue;
      const el = rowElementsRef.current.get(key);
      if (el?.isConnected) {
        if (syncStreamingShrinkHold(key, el)) changed = true;
      } else {
        releaseStreamingFloor(key, el);
      }
    }
    if (streamingShrinkHoldsRef.current.size > 0) scheduleStreamingShrinkSettle();
    return changed;
  }, [
    releaseStreamingFloor,
    rowElementsRef,
    rowsRef,
    scheduleStreamingShrinkSettle,
    syncStreamingShrinkHold,
    windowRef,
  ]);

  return {
    armLeavingBand,
    streamingPeaksRef,
    streamingContentRef,
    settleExpiredStreamingShrinksRef,
    clearAllStreamingShrinkHolds,
    shiftStreamingFloor,
    unwatchStreamingContent,
    syncStreamingShrinkHold,
    releaseEndedStreamingFloors,
    syncMountedStreamingShrinks,
  };
}
