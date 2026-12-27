import { type MutableRefObject, type RefObject, useEffect, useMemo } from 'react';
import { roundToDevicePixel } from './transcript-list-geometry';

/** One write of the view's offset (TranscriptList.tsx `writeScroll`). */
export interface ScrollWrite {
  /** The offset the view stood at. */
  before: number;
  /** The offset asked for. */
  target: number;
  /** What is written, where that is not `target`; null leaves the view where it stands. */
  write?: number | null;
  /** The write keeps the reader's rows where they are on screen. */
  keepsRows?: boolean;
  /** Told of even when the view did not move. */
  always?: boolean;
  /** The write's name in the diagnostics, and what it says there beside where it moved the view from and to. */
  event?: string;
  fields?: (landed: number) => Record<string, number>;
}

/** Measured-size corrections held while a wheel ramp or a touch scroll owns
 *  the viewport. A scrollTop write cancels Chromium's animated wheel scroll and
 *  iOS WebKit's touch fling, so a correction translates the spacer instead and
 *  lands as one scroll write once the scroll is over. The logical offset is the
 *  native one plus the held amount. A write landed under native 0 mid-fling is
 *  cancelled by WebKit, so a positive hold waits there for the scroll to settle;
 *  an iOS rubber-band overscroll puts native outside [0, max] and a landing
 *  waits for the bounce. */
export type TouchScrollDeviation = {
  /** Logical offset minus the native scrollTop. */
  amount(): number;
  /** Holds a logical target as a row offset; false when no held scroll owns
   *  the viewport (or the target is at the top edge) and the caller must
   *  write it natively. */
  hold(target: number): boolean;
  /** Lands the hold now if the logical offset reached the top (each scroll). */
  landAtEdge(): void;
  /** A finger lands while the native offset rests at 0 with history held
   *  above it: lands the hold, so the drag that follows can reach it. */
  landForTouch(): void;
  /** Lands any active hold immediately (e.g. on an explicit disclosure click). */
  landNow(): boolean;
  /** A native write that lands a logical target directly supersedes the hold. */
  drop(): void;
  cancel(): void;
};

const DISCLOSURE_CLICK_SELECTOR =
  '.tool-activity-header, .tool-activity-item-header[data-disclosure="true"], .tool-card > .tool-header, .tool-activity-preview-more, [aria-expanded]';

function isDisclosureClickTarget(target: EventTarget | null): boolean {
  if (!target || typeof target !== 'object') return false;
  const candidate = target as {
    closest?: (selector: string) => unknown;
    parentElement?: { closest?: (selector: string) => unknown } | null;
  };
  const element = typeof candidate.closest === 'function' ? candidate : candidate.parentElement;
  return Boolean(element && typeof element.closest === 'function' && element.closest(DISCLOSURE_CLICK_SELECTOR));
}

/** The logical offset is at the real top: a hold must not stand. Native 0
 *  with history held above it is not: the momentum is still on it. */
function atTopEdge(logical: number): boolean {
  return logical <= 0;
}

const TOP_EDGE_PX = 1;

/** Overscrolled past either end (a rubber band still bouncing). */
function overscrolled(element: HTMLDivElement): boolean {
  const native = element.scrollTop;
  return native < 0 || native > element.scrollHeight - element.clientHeight + TOP_EDGE_PX;
}

export function createTouchScrollDeviation({
  getViewport,
  getSpacer,
  hasTouchScroll,
  clampAtEdge,
  writeScroll,
}: {
  getViewport(): HTMLDivElement | null;
  getSpacer(): HTMLDivElement | null;
  hasTouchScroll(): boolean;
  /** The hold belongs to a touch scroll: it lands early at the top edge. */
  clampAtEdge(): boolean;
  writeScroll(element: HTMLElement, write: ScrollWrite): number;
}): TouchScrollDeviation {
  let amount = 0;
  /** The native offset `amount` was last held at. */
  let heldAt = 0;
  let frame = 0;
  const paint = () => {
    const space = getSpacer();
    if (!space) return;
    const painted = amount ? roundToDevicePixel(amount) : 0;
    space.style.transform = painted ? `translateY(${-painted}px)` : '';
    // A transform leaves the in-flow extent unchanged; the negative margin
    // keeps the native end on the lifted rows' end.
    space.style.marginBottom = painted > 0 ? `${-painted}px` : '';
  };
  /** False (nothing written) while the viewport is overscrolled. */
  const land = (): boolean => {
    const element = getViewport();
    if (element && overscrolled(element)) return false;
    const held = amount;
    // The native offset is read while the row offset still stands: a held
    // negative amount extends the scrollable overflow, and dropping it first
    // could clamp the native offset before it is read.
    const before = element ? element.scrollTop : 0;
    amount = 0;
    paint();
    if (!element) return true;
    writeScroll(element, {
      before,
      target: Math.max(0, before + held),
      keepsRows: true,
      always: true,
      event: 'touch-hold-settle',
      fields: () => ({ held }),
    });
    return true;
  };
  /** A wheel ramp blocked by a native scroll edge with held offset beyond it:
   *  no native travel remains in that direction, so land immediately. At the
   *  bottom only a wheel that came down to it is blocked: one a shrink clamped
   *  there may be on its way up. A negative hold also lands once the wheel
   *  carries the logical offset past the top: the rows would stand below the
   *  list's top. A positive hold at the bottom already aligns the visual end
   *  via negative marginBottom and waits for the wheel ramp to settle. */
  const wheelAtEdge = (): boolean => {
    const element = getViewport();
    if (!element || clampAtEdge()) return false;
    if (amount > 0) return element.scrollTop <= TOP_EDGE_PX;
    if (amount < 0) {
      return (
        element.scrollTop + amount < 0 ||
        (element.scrollTop > heldAt && element.scrollTop >= element.scrollHeight - element.clientHeight - TOP_EDGE_PX)
      );
    }
    return false;
  };
  const settle = () => {
    frame = 0;
    if (!amount) return;
    if ((hasTouchScroll() && !wheelAtEdge()) || !land()) frame = window.requestAnimationFrame(settle);
  };
  return {
    amount: () => amount,
    hold(target) {
      const element = getViewport();
      if (!element || !hasTouchScroll()) return false;
      const native = element.scrollTop;
      if (clampAtEdge() && atTopEdge(target)) return false;
      const next = target - native;
      amount = Math.abs(next) < 0.5 ? 0 : roundToDevicePixel(next);
      heldAt = native;
      paint();
      if (amount && !frame) frame = window.requestAnimationFrame(settle);
      return true;
    },
    landAtEdge() {
      if (!amount) return;
      const element = getViewport();
      if (!element) return;
      if (clampAtEdge()) {
        if (atTopEdge(element.scrollTop + amount)) land();
      } else if (wheelAtEdge()) {
        land();
      }
    },
    landForTouch() {
      if (amount <= 0) return;
      const element = getViewport();
      if (element && element.scrollTop <= TOP_EDGE_PX) land();
    },
    landNow() {
      if (!amount) return true;
      const landed = land();
      if (landed && frame) {
        window.cancelAnimationFrame(frame);
        frame = 0;
      }
      return landed;
    },
    drop() {
      if (!amount) return;
      amount = 0;
      paint();
    },
    cancel() {
      if (frame) window.cancelAnimationFrame(frame);
      frame = 0;
    },
  };
}

export function useTouchScrollDeviation({
  viewport,
  spacer,
  hasTouchScrollRef,
  touchHoldsRef,
  writeScroll,
}: {
  viewport: RefObject<HTMLDivElement | null>;
  spacer: RefObject<HTMLDivElement | null>;
  hasTouchScrollRef: MutableRefObject<() => boolean>;
  touchHoldsRef: MutableRefObject<() => boolean>;
  writeScroll(element: HTMLElement, write: ScrollWrite): number;
}): TouchScrollDeviation {
  const deviation = useMemo(
    () =>
      createTouchScrollDeviation({
        getViewport: () => viewport.current,
        getSpacer: () => spacer.current,
        hasTouchScroll: () => hasTouchScrollRef.current(),
        clampAtEdge: () => touchHoldsRef.current(),
        writeScroll,
      }),
    [viewport, spacer, hasTouchScrollRef, touchHoldsRef, writeScroll]
  );
  useEffect(() => () => deviation.cancel(), [deviation]);
  // On the viewport itself, so the landing's write precedes the follow hook's
  // touchstart (delegated from the root), which notes when the last one was made.
  // Explicit disclosure clicks also land any active deviation before the
  // card toggles and starts its height transition.
  useEffect(() => {
    const element = viewport.current;
    if (!element) return undefined;
    const landForTouch = () => deviation.landForTouch();
    const landForDisclosureClick = (event: MouseEvent) => {
      if (deviation.amount() !== 0 && isDisclosureClickTarget(event.target)) {
        deviation.landNow();
      }
    };
    element.addEventListener('touchstart', landForTouch, { passive: true });
    element.addEventListener('click', landForDisclosureClick, { capture: true });
    return () => {
      element.removeEventListener('touchstart', landForTouch);
      element.removeEventListener('click', landForDisclosureClick, { capture: true });
    };
  }, [viewport, deviation]);
  return deviation;
}
