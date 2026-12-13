import { type PointerEvent as ReactPointerEvent, useEffect, useRef } from 'react';
import type { Pool } from './provider-account-pool';

/** Pointer-driven reorder: the grabbed row lifts and follows the pointer; the
 *  rows it passes slide out of its way; release commits the new order. HTML5
 *  drag left the row in place under a translucent ghost, so this owns the gesture itself. */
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
type PointerReorderState = {
  drag: DragState | null;
  setDrag: (next: DragState | null) => void;
  listRef: React.RefObject<HTMLOListElement | null>;
};

export function usePointerReorder(
  pool: Pool | null,
  pending: boolean,
  reorder: (from: number, to: number) => void,
  { drag, setDrag, listRef }: PointerReorderState
) {
  const gesture = useRef<DragState | null>(null);
  const handle = useRef<HTMLElement | null>(null);
  const liftedRow = useRef<HTMLElement | null>(null);
  const frame = useRef(0);
  const paintLift = () => {
    frame.current = 0;
    const state = gesture.current;
    if (state?.moved && liftedRow.current)
      liftedRow.current.style.transform = `translateY(${state.y - state.startY}px)`;
  };
  const beginDrag = (event: ReactPointerEvent<HTMLElement>, index: number, id: string) => {
    if (pending || event.pointerType !== 'mouse' || event.button !== 0 || !pool) return;
    const target = event.target as Element;
    // Portalled popups (the sign-in flow) bubble here through React; only the row's own DOM drags.
    if (!event.currentTarget.contains(target) || target.closest('.settings-resource-actions, input')) return;
    const row = event.currentTarget.closest<HTMLElement>('li');
    if (!row) return;
    const rect = row.getBoundingClientRect();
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
    if (!state || !pool || !listRef.current) return;
    // Released outside every row before the drag began: that press is over.
    if (!(event.buttons & 1)) {
      clearGesture();
      return;
    }
    const moved = state.moved || Math.abs(event.clientY - state.startY) > DRAG_THRESHOLD_PX;
    if (!moved) return;
    if (!state.moved) {
      // Captured only now, so a press that never moves stays a click on what it pressed.
      handle.current?.setPointerCapture(event.pointerId);
      window.getSelection()?.removeAllRanges();
    }
    // Target slot from the lifted row's CENTER against the list's row grid.
    const listTop = listRef.current.getBoundingClientRect().top;
    const center = event.clientY - state.offset + state.rowHeight / 2 - listTop;
    const to = Math.max(0, Math.min(pool.accounts.length - 1, Math.floor(center / state.rowHeight)));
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
    if (liftedRow.current) liftedRow.current.style.transform = '';
    liftedRow.current = null;
    handle.current = null;
    gesture.current = null;
    setDrag(null);
  };
  const endDrag = (event: ReactPointerEvent<HTMLElement>) => {
    const state = gesture.current;
    if (!state) return;
    try {
      handle.current?.releasePointerCapture(event.pointerId);
    } catch {
      /* already released */
    }
    const { from, to, moved } = state;
    clearGesture();
    if (moved) reorder(from, to);
  };
  const dragging = drag !== null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: clearGesture is recreated every render but only touches refs and a state setter; the listener must follow `dragging` only.
  useEffect(() => {
    if (!dragging) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      clearGesture();
    };
    // Window capture runs ahead of Settings' own Escape (document capture), which would close the page under the drag.
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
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
  return { beginDrag, moveDrag, endDrag, clearGesture, rowStyle };
}
