import {
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  useEffect,
  useRef,
  useState,
} from 'react';
import { TOUCH_SLOP_PX } from './remote-touch-gestures';

/** Pointer-driven reorder of a vertical list of rows (of any height): the grabbed
 *  row lifts and follows the pointer, the rows it passes slide out of its way,
 *  release commits the new order. HTML5 drag left the row in place under a
 *  translucent ghost, so this owns the gesture itself.
 *
 *  Wiring: `listRef` on the list; on each row's handle `onPointerDown={(e) =>
 *  beginDrag(e, id)}`, `onPointerMove={moveDrag}`, `onPointerUp={endDrag}`,
 *  `onPointerCancel={clearGesture}`, `onKeyDown={(e) => keyDown(e, id)}`
 *  (Alt+ArrowUp/Down moves one place, never from a text field); `style={rowStyle(index)}` on each row.
 *  A handle that also acts on a click adds `onClickCapture={clickCapture}`.
 *  Only a primary pointer starts a drag, and until that ends no other pointer has a say in it.
 *  Escape, the window losing focus or the handle losing its capture cancels a drag. Once the pointer moves the
 *  handle captures it and carries data-dragging="true", so a handle marked data-drag-handle
 *  (drag-feedback.css) keeps the grabbing cursor wherever the pointer goes. */
export type DragState = {
  id: string;
  from: number;
  to: number;
  offset: number; // pointer Y − row top at grab time
  startX: number;
  startY: number;
  rowHeight: number;
  gap: number; // space between two rows
  y: number; // current pointer Y
  moved: boolean;
  pointerId: number;
  hold: boolean; // a touch or pen press that lifts by the long-press, not by moving
};
const DRAG_THRESHOLD_PX = 4;

export type PointerReorderOptions = {
  /** The rows' ids in display order; null while the list loads. */
  ids: readonly string[] | null;
  /** No drag starts or commits and Alt+Arrow moves nothing while true. */
  disabled?: boolean;
  /** Moves the row at `from` to `to`. */
  onReorder(from: number, to: number): void;
  /** The row a handle lifts: its closest ancestor matching this. */
  rowSelector?: string;
  /** A press inside these stays with the control it hit. */
  ignore?: string;
  /** Touch and pen presses drag too; give the handle data-drag-handle="grip touch" (or "touch" on a row that is its own handle).
   *  'hold': such a press lifts only by the app's long-press (touch-gestures.ts), so a swipe over the handle still
   *  scrolls; the handle adds `onContextMenu={holdDrag}` and data-drag-handle="hold". */
  touch?: boolean | 'hold';
};

export function usePointerReorder<List extends HTMLElement = HTMLElement>({
  ids,
  disabled = false,
  onReorder,
  rowSelector = 'li',
  ignore = 'input, textarea, select',
  touch = false,
}: PointerReorderOptions) {
  const [drag, setDrag] = useState<DragState | null>(null);
  const listRef = useRef<List>(null);
  const gesture = useRef<DragState | null>(null);
  const handle = useRef<HTMLElement | null>(null);
  const captured = useRef<{ pointerId: number; onLost(event: Event): void } | null>(null);
  const liftedRow = useRef<HTMLElement | null>(null);
  // Each row's resting midpoint from the list top, measured before anything moves.
  const middles = useRef<number[]>([]);
  // The last press on a handle became a drag.
  const dragged = useRef(false);
  const frame = useRef(0);
  const paintLift = () => {
    frame.current = 0;
    const state = gesture.current;
    if (state?.moved && liftedRow.current)
      liftedRow.current.style.transform = `translateY(${state.y - state.startY}px)`;
  };
  const beginDrag = (event: ReactPointerEvent<HTMLElement>, id: string) => {
    if (event.isPrimary === false || gesture.current?.moved) return;
    dragged.current = false;
    if (disabled || !ids || event.button !== 0) return;
    const byTouch = event.pointerType !== 'mouse';
    if (byTouch && !touch) return;
    const index = ids.indexOf(id);
    if (index < 0) return;
    const target = event.target as Element;
    // Portalled popups (the sign-in flow) bubble here through React; only the row's own DOM drags.
    if (!event.currentTarget.contains(target) || target.closest(ignore)) return;
    const row = event.currentTarget.closest<HTMLElement>(rowSelector);
    if (!row) return;
    const rect = row.getBoundingClientRect();
    const list = listRef.current;
    const listTop = list?.getBoundingClientRect().top ?? 0;
    const boxes = list
      ? [...list.children].filter((child) => child.matches(rowSelector)).map((child) => child.getBoundingClientRect())
      : [];
    middles.current = boxes.map((box) => box.top + box.height / 2 - listTop);
    const [upper, lower] = boxes.slice(Math.max(index - 1, 0));
    handle.current = event.currentTarget;
    liftedRow.current = row;
    gesture.current = {
      id,
      from: index,
      to: index,
      offset: event.clientY - rect.top,
      startX: event.clientX,
      startY: event.clientY,
      rowHeight: rect.height,
      gap: lower ? lower.top - upper.top - upper.height : 0,
      y: event.clientY,
      moved: false,
      pointerId: event.pointerId,
      hold: byTouch && touch === 'hold',
    };
  };
  // The handle is captured only now, so a press that never lifts stays a click on what it pressed.
  // False when the pointer is gone and cannot be captured: its gesture is over.
  const lift = (state: DragState): boolean => {
    const held = handle.current;
    if (!held) return false;
    try {
      held.setPointerCapture(state.pointerId);
    } catch {
      clearGesture();
      return false;
    }
    state.moved = true;
    dragged.current = true;
    // The touched child's own capture, taken over here, reports its loss through the handle.
    const onLost = (event: Event) => {
      if (event.target === held) clearGesture(event as PointerEvent);
    };
    captured.current = { pointerId: state.pointerId, onLost };
    held.addEventListener('lostpointercapture', onLost);
    held.dataset.dragging = 'true';
    window.getSelection()?.removeAllRanges();
    return true;
  };
  const holdDrag = (event: ReactMouseEvent<HTMLElement>) => {
    const state = gesture.current;
    if (!state?.hold) return;
    if (!state.moved) {
      if (!lift(state)) return;
      setDrag({ ...state });
    }
    // Claimed, so touch-gestures.ts holds the page still under the finger and drops the release's click.
    event.preventDefault();
    event.stopPropagation();
  };
  /** The click a drag's release makes on the handle is the drag's; one from the keyboard is not. */
  const clickCapture = (event: ReactMouseEvent<HTMLElement>) => {
    if (!dragged.current || event.detail === 0) return;
    dragged.current = false;
    event.preventDefault();
    event.stopPropagation();
  };
  const moveDrag = (event: ReactPointerEvent<HTMLElement>) => {
    const state = gesture.current;
    if (!state || event.pointerId !== state.pointerId || !ids || !listRef.current) return;
    // Released outside every row before the drag began: that press is over.
    if (!(event.buttons & 1)) {
      clearGesture();
      return;
    }
    if (state.hold && !state.moved) {
      if (Math.hypot(event.clientX - state.startX, event.clientY - state.startY) > TOUCH_SLOP_PX) clearGesture();
      return;
    }
    const lifting = !state.moved;
    if (lifting) {
      if (Math.abs(event.clientY - state.startY) <= DRAG_THRESHOLD_PX) return;
      if (!lift(state)) return;
    }
    // The lifted row passes a neighbour once its leading edge crosses that row's resting middle.
    const top = event.clientY - state.offset - listRef.current.getBoundingClientRect().top;
    const last = Math.min(ids.length, middles.current.length) - 1;
    let to = state.from;
    while (to < last && top + state.rowHeight >= middles.current[to + 1]) to += 1;
    if (to === state.from) while (to > 0 && top < middles.current[to - 1]) to -= 1;
    const slotChanged = lifting || to !== state.to;
    state.y = event.clientY;
    state.to = to;
    if (slotChanged) {
      // Paint the lift synchronously with the slot change so the row never
      // shows one frame in place while its neighbours already shifted.
      if (frame.current) cancelAnimationFrame(frame.current);
      paintLift();
      setDrag({ ...state });
    } else if (typeof requestAnimationFrame !== 'function') {
      paintLift();
    } else if (!frame.current) {
      frame.current = requestAnimationFrame(paintLift);
    }
  };
  /** Drops the gesture; an event of a pointer other than its own changes nothing. */
  const clearGesture = (event?: { pointerId: number }) => {
    if (event && event.pointerId !== gesture.current?.pointerId) return;
    if (frame.current) {
      cancelAnimationFrame(frame.current);
      frame.current = 0;
    }
    if (handle.current && captured.current) {
      handle.current.removeEventListener('lostpointercapture', captured.current.onLost);
      try {
        handle.current.releasePointerCapture(captured.current.pointerId);
      } catch {
        /* already released */
      }
    }
    captured.current = null;
    if (liftedRow.current) liftedRow.current.style.transform = '';
    if (handle.current) delete handle.current.dataset.dragging;
    liftedRow.current = null;
    handle.current = null;
    gesture.current = null;
    setDrag(null);
  };
  const endDrag = (event: ReactPointerEvent<HTMLElement>) => {
    const state = gesture.current;
    if (!state || event.pointerId !== state.pointerId) return;
    const { from, to, moved } = state;
    clearGesture();
    if (moved && !disabled) onReorder(from, to);
  };
  const keyDown = (event: ReactKeyboardEvent<HTMLElement>, id: string) => {
    if (disabled || !ids || !event.altKey || !['ArrowUp', 'ArrowDown'].includes(event.key)) return;
    const target = event.target as HTMLElement;
    if (!event.currentTarget.contains(target)) return;
    // Alt+Arrow in a text field is the field's own (word and line moves); on a
    // dropdown it opens the menu.
    if (target.closest('input, textarea, select, [role="combobox"]') || target.isContentEditable) return;
    event.preventDefault();
    const from = ids.indexOf(id);
    const to = from + (event.key === 'ArrowUp' ? -1 : 1);
    if (from >= 0 && to >= 0 && to < ids.length) onReorder(from, to);
  };
  const dragging = drag !== null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: clearGesture is recreated every render but only touches refs and a state setter; the listeners must follow `dragging` only.
  useEffect(() => {
    if (!dragging) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      clearGesture();
    };
    // A release outside the window (Alt+Tab mid-drag) never reaches the handle.
    const onBlur = () => clearGesture();
    // Window capture runs ahead of Settings' own Escape (document capture), which would close the page under the drag.
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('blur', onBlur);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('blur', onBlur);
    };
  }, [dragging]);
  useEffect(
    () => () => {
      if (frame.current) cancelAnimationFrame(frame.current);
    },
    []
  );
  const rowStyle = (index: number): React.CSSProperties | undefined => {
    if (!drag?.moved || index === drag.from) return undefined;
    const step = drag.rowHeight + drag.gap;
    if (drag.from < drag.to && index > drag.from && index <= drag.to) return { transform: `translateY(-${step}px)` };
    if (drag.from > drag.to && index >= drag.to && index < drag.from) return { transform: `translateY(${step}px)` };
    return undefined;
  };
  return {
    drag,
    listRef,
    beginDrag,
    moveDrag,
    endDrag,
    holdDrag,
    clickCapture,
    clearGesture,
    keyDown,
    rowStyle,
  };
}
