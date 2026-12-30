// Input behavior of ZoomFrame, one hook per concern: hover scope for the zoom
// keys, how the scroller's viewport is tracked, wheel/key zoom, the mouse drag
// (Visualize's picture panes take it too) and click-toggle. ZoomFrame owns the
// zoom state they act on.
import { type DragEvent, type MouseEvent, type PointerEvent, type RefObject, useEffect, useRef, useState } from 'react';
import { clickZoomTarget, stepSnapped, wheelZoomScale, type ZoomMode, type ZoomRange } from './zoom-range';
import { registerZoomTarget } from './zoom-target';

const DRAG_SLOP_PX = 4;
export const SAME_SCALE = 0.005;
const INTERACTIVE = 'button, a, input, [role="button"]';

/** The zoom values the event handlers read without re-subscribing. */
export interface ZoomLive {
  scale: number;
  fit: number;
  mode: ZoomMode;
  ready: boolean;
}

/** Where the content starts inside the scroller's scrollable extent. */
export function contentOrigin(node: HTMLElement) {
  const child = node.firstElementChild as HTMLElement | null;
  if (!child) return { x: 0, y: 0 };
  const box = node.getBoundingClientRect();
  const rect = child.getBoundingClientRect();
  return {
    x: rect.left - box.left - node.clientLeft + node.scrollLeft,
    y: rect.top - box.top - node.clientTop + node.scrollTop,
  };
}

/** `hover` is the pointer being over the frame, which scopes the zoom keys. */
export function useZoomFrameHover() {
  const hover = useRef(false);
  const frameHandlers = {
    onPointerEnter() {
      hover.current = true;
    },
    onPointerLeave() {
      hover.current = false;
    },
  };
  return { hover, frameHandlers };
}

/** Tracks the scroller's size and the content point at its centre. Fixed mode
 *  keeps that point across a resize; fit refits through the new viewport. */
export function useZoomViewport({
  scroller,
  live,
  centre,
}: {
  scroller: RefObject<HTMLDivElement | null>;
  live: RefObject<ZoomLive>;
  centre: RefObject<{ cx: number; cy: number } | null>;
}) {
  const [viewport, setViewport] = useState({ width: 0, height: 0 });
  useEffect(() => {
    const node = scroller.current;
    if (!node) return undefined;
    // Hidden, it has no size and no scroll of its own: what it shows keeps the ones it was left at.
    const laidOut = () => node.clientWidth > 0 && node.clientHeight > 0;
    const trackCentre = () => {
      if (!laidOut()) return;
      const origin = contentOrigin(node);
      centre.current = {
        cx: node.scrollLeft + node.clientWidth / 2 - origin.x,
        cy: node.scrollTop + node.clientHeight / 2 - origin.y,
      };
    };
    const onResize = () => {
      if (!laidOut()) return;
      const width = node.clientWidth;
      const height = node.clientHeight;
      setViewport((current) => (current.width === width && current.height === height ? current : { width, height }));
      const kept = centre.current;
      if (live.current.mode === 'fixed' && kept) {
        const origin = contentOrigin(node);
        node.scrollLeft = kept.cx + origin.x - width / 2;
        node.scrollTop = kept.cy + origin.y - height / 2;
      }
    };
    onResize();
    trackCentre();
    node.addEventListener('scroll', trackCentre, { passive: true });
    if (typeof ResizeObserver !== 'function') return () => node.removeEventListener('scroll', trackCentre);
    const observer = new ResizeObserver(onResize);
    observer.observe(node);
    return () => {
      node.removeEventListener('scroll', trackCentre);
      observer.disconnect();
    };
  }, [scroller, live, centre]);
  return viewport;
}

/** Ctrl+wheel zooms at the cursor; Ctrl/Cmd +, -, 0 zoom at the centre when
 *  this frame is the zoom target (focus inside it, else the pointer over it). */
export function useZoomWheelAndKeys({
  scroller,
  frameRef,
  live,
  hover,
  range,
  setFixed,
  setFit,
}: {
  scroller: RefObject<HTMLDivElement | null>;
  frameRef: RefObject<HTMLDivElement | null>;
  live: RefObject<ZoomLive>;
  hover: RefObject<boolean>;
  range: ZoomRange;
  setFixed(value: number, px?: number, py?: number): void;
  setFit(px?: number, py?: number): void;
}) {
  useEffect(() => {
    const node = scroller.current;
    if (!node) return undefined;
    const onWheel = (event: WheelEvent) => {
      if (!event.ctrlKey) return;
      event.preventDefault();
      if (!live.current.ready) return;
      const box = node.getBoundingClientRect();
      setFixed(
        wheelZoomScale(live.current.scale, event.deltaY, event.deltaMode, node.clientHeight),
        event.clientX - box.left - node.clientLeft,
        event.clientY - box.top - node.clientTop
      );
    };
    // Keys go through the shared target registry, which hands one to the
    // focused zoom host (else the hovered one) - never to two at once.
    const frame = frameRef.current;
    const unregister = frame
      ? registerZoomTarget({
          element: frame,
          enabled: () => live.current.ready,
          hovered: () => hover.current,
          command(input) {
            if (input === 'reset') setFit();
            else setFixed(stepSnapped(live.current.scale, input === 'in' ? 1 : -1, range));
          },
        })
      : undefined;
    node.addEventListener('wheel', onWheel, { passive: false });
    return () => {
      node.removeEventListener('wheel', onWheel);
      unregister?.();
    };
  }, [frameRef, hover, live, range, scroller, setFit, setFixed]);
}

interface Press {
  x: number;
  y: number;
  left: number;
  top: number;
  /** Something overflowed as it began: it moves that. */
  pan: boolean;
  moved: boolean;
  target: HTMLElement;
}

/** A mouse drag moves what overflows the scroller these handlers are on. `onPress` hears of each press that moved nothing;
 *  one that did is no click to anything around. */
export function useDragScroll(
  enabled: boolean,
  onPress?: (event: PointerEvent<HTMLDivElement>, target: HTMLElement) => void
) {
  const press = useRef<Press | null>(null);
  /** The press that moved something, until the click it ends in. */
  const panned = useRef<Press | null>(null);
  return {
    onPointerDown(event: PointerEvent<HTMLDivElement>) {
      panned.current = null;
      const node = event.currentTarget;
      const target = event.target as HTMLElement;
      if (!enabled || event.button !== 0 || event.pointerType !== 'mouse') return;
      // Capture would retarget the click away from buttons and links.
      if (target.closest?.(INTERACTIVE)) return;
      if (target === node) {
        const box = node.getBoundingClientRect();
        const x = event.clientX - box.left - node.clientLeft;
        const y = event.clientY - box.top - node.clientTop;
        // Its own scroll bars.
        if (x < 0 || x >= node.clientWidth || y >= node.clientHeight) return;
      }
      const pan = node.scrollWidth > node.clientWidth || node.scrollHeight > node.clientHeight;
      press.current = {
        x: event.clientX,
        y: event.clientY,
        left: node.scrollLeft,
        top: node.scrollTop,
        pan,
        moved: false,
        target,
      };
      if (pan) node.setPointerCapture?.(event.pointerId);
    },
    onPointerMove(event: PointerEvent<HTMLDivElement>) {
      const drag = press.current;
      if (!drag) return;
      const dx = event.clientX - drag.x;
      const dy = event.clientY - drag.y;
      if (!drag.moved && Math.hypot(dx, dy) > DRAG_SLOP_PX) drag.moved = true;
      if (drag.moved && drag.pan) {
        panned.current = drag;
        event.currentTarget.scrollLeft = drag.left - dx;
        event.currentTarget.scrollTop = drag.top - dy;
      }
    },
    onPointerUp(event: PointerEvent<HTMLDivElement>) {
      const ended = press.current;
      press.current = null;
      if (ended && !ended.moved) onPress?.(event, ended.target);
      // Its click, if it has one, comes in this same turn; a later one is another's.
      setTimeout(() => {
        if (panned.current === ended) panned.current = null;
      });
    },
    onPointerCancel() {
      press.current = null;
      panned.current = null;
    },
    onDragStart(event: DragEvent<HTMLDivElement>) {
      // The browser's own drag of a picture would end the press.
      if (press.current?.pan) event.preventDefault();
    },
    onClickCapture(event: MouseEvent<HTMLDivElement>) {
      if (panned.current) event.stopPropagation();
      panned.current = null;
    },
  };
}

/** (clickToggle) A click on an image toggles fit ↔ 100%, beside the drag. Returns the scroller's pointer handlers. */
export function useZoomPointerGesture({
  clickToggle,
  live,
  setFixed,
  setFit,
}: {
  clickToggle: boolean;
  live: RefObject<ZoomLive>;
  setFixed(value: number, px?: number, py?: number): void;
  setFit(px?: number, py?: number): void;
}) {
  return useDragScroll(true, (event, pressed) => {
    if (pressed.tagName !== 'IMG' || !clickToggle || !live.current.ready) return;
    const box = event.currentTarget.getBoundingClientRect();
    const target = clickZoomTarget(
      live.current.mode === 'fit' || Math.abs(live.current.scale - live.current.fit) < SAME_SCALE,
      live.current.fit
    );
    const px = event.clientX - box.left - event.currentTarget.clientLeft;
    const py = event.clientY - box.top - event.currentTarget.clientTop;
    if (target.mode === 'fit') setFit(px, py);
    else setFixed(target.scale, px, py);
  });
}
