import {
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  useEffect,
  useRef,
  useState,
} from 'react';

/** Pointer-driven reorder of a vertical list of rows (of any height): the grabbed
 *  row lifts and follows the pointer, the rows it passes slide out of its way,
 *  release commits the new order. HTML5 drag left the row in place under a
 *  translucent ghost, so this owns the gesture itself.
 *
 *  Wiring: `listRef` on the list; on each row's handle `onPointerDown={(e) =>
 *  beginDrag(e, id)}`, `onPointerMove={moveDrag}`, `onPointerUp={endDrag}`,
 *  `onPointerCancel={clearGesture}`, `onKeyDown={(e) => keyDown(e, id)}`
 *  (Alt+ArrowUp/Down moves one place, never from a text field); `style={rowStyle(index)}` on each row.
 *  Escape, the window losing focus or the handle losing its capture cancels a drag. Once the pointer moves the
 *  handle captures it and carries data-dragging="true", so a handle marked data-drag-handle
 *  (drag-feedback.css) keeps the grabbing cursor wherever the pointer goes. */
export type DragState = {
  id: string;
  from: number;
  to: number;
  offset: number; // pointer Y − row top at grab time
  startY: number;
  rowHeight: number;
  y: number; // current pointer Y
  moved: boolean;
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
  /** Touch and pen presses drag too; give the handle data-drag-handle="touch". */
  touch?: boolean;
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
  const captured = useRef<{ pointerId: number; onLost: () => void } | null>(null);
  const liftedRow = useRef<HTMLElement | null>(null);
  // Each row's resting midpoint from the list top, measured before anything moves.
  const middles = useRef<number[]>([]);
  const frame = useRef(0);
  const paintLift = () => {
    frame.current = 0;
    const state = gesture.current;
    if (state?.moved && liftedRow.current)
      liftedRow.current.style.transform = `translateY(${state.y - state.startY}px)`;
  };
  const beginDrag = (event: ReactPointerEvent<HTMLElement>, id: string) => {
    if (disabled || !ids || event.button !== 0) return;
    if (event.pointerType !== 'mouse' && !touch) return;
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
    middles.current = list
      ? [...list.children]
          .filter((child) => child.matches(rowSelector))
          .map((child) => {
            const box = child.getBoundingClientRect();
            return box.top + box.height / 2 - listTop;
          })
      : [];
    handle.current = event.currentTarget;
    liftedRow.current = row;
    gesture.current = {
      id,
      from: index,
      to: index,
      offset: event.clientY - rect.top,
      startY: event.clientY,
      rowHeight: rect.height,
      y: event.clientY,
      moved: false,
    };
  };
  const moveDrag = (event: ReactPointerEvent<HTMLElement>) => {
    const state = gesture.current;
    if (!state || !ids || !listRef.current) return;
    // Released outside every row before the drag began: that press is over.
    if (!(event.buttons & 1)) {
      clearGesture();
      return;
    }
    const moved = state.moved || Math.abs(event.clientY - state.startY) > DRAG_THRESHOLD_PX;
    if (!moved) return;
    if (!state.moved) {
      // Captured only now, so a press that never moves stays a click on what it pressed.
      const held = handle.current;
      if (held) {
        held.setPointerCapture(event.pointerId);
        captured.current = { pointerId: event.pointerId, onLost: () => clearGesture() };
        held.addEventListener('lostpointercapture', captured.current.onLost);
        held.dataset.dragging = 'true';
      }
      window.getSelection()?.removeAllRanges();
    }
    // The lifted row passes a neighbour once its leading edge crosses that row's resting middle.
    const top = event.clientY - state.offset - listRef.current.getBoundingClientRect().top;
    const last = Math.min(ids.length, middles.current.length) - 1;
    let to = state.from;
    while (to < last && top + state.rowHeight >= middles.current[to + 1]) to += 1;
    if (to === state.from) while (to > 0 && top < middles.current[to - 1]) to -= 1;
    const slotChanged = !state.moved || to !== state.to;
    state.y = event.clientY;
    state.to = to;
    state.moved = true;
    if (slotChanged) {
      // Paint the lift synchronously with the slot change so the row never
      // shows one frame in place while its neighbours already shifted.
      if (frame.current) {
        cancelAnimationFrame(frame.current);
        frame.current = 0;
      }
      if (liftedRow.current) liftedRow.current.style.transform = `translateY(${state.y - state.startY}px)`;
      setDrag({ ...state });
    } else if (typeof requestAnimationFrame !== 'function') {
      paintLift();
    } else if (!frame.current) {
      frame.current = requestAnimationFrame(paintLift);
    }
  };
  const clearGesture = () => {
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
  const endDrag = () => {
    const state = gesture.current;
    if (!state) return;
    const { from, to, moved } = state;
    clearGesture();
    if (moved && !disabled) onReorder(from, to);
  };
  const keyDown = (event: ReactKeyboardEvent<HTMLElement>, id: string) => {
    if (disabled || !ids || !event.altKey || !['ArrowUp', 'ArrowDown'].includes(event.key)) return;
    const target = event.target as HTMLElement;
    if (!event.currentTarget.contains(target)) return;
    // Alt+Arrow in a text field is the field's own (word and line moves).
    if (target.closest('input, textarea, select') || target.isContentEditable) return;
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
    if (drag.from < drag.to && index > drag.from && index <= drag.to)
      return { transform: `translateY(-${drag.rowHeight}px)` };
    if (drag.from > drag.to && index >= drag.to && index < drag.from)
      return { transform: `translateY(${drag.rowHeight}px)` };
    return undefined;
  };
  return { drag, listRef, beginDrag, moveDrag, endDrag, clearGesture, keyDown, rowStyle };
}
