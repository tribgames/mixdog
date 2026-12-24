import {
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  useEffect,
  useRef,
  useState,
} from 'react';
import { type DragLift, liftItem } from './drag-lift';
import { TOUCH_SLOP_PX } from './remote-touch-gestures';
import { useStableCallback } from './use-stable-callback';

/** Pointer-driven reorder of a vertical list of rows (of any height), for a mouse, a finger and a pen: the held row
 *  is lifted off its place and follows the pointer (drag-lift.ts), a line marks where letting go puts it, and release
 *  commits the new order. Off the list, or where `accepts` says no, a release changes nothing and nothing is marked.
 *
 *  Wiring: `listRef` on the list; on each row's handle `onPointerDown={(e) =>
 *  beginDrag(e, id)}`, `onKeyDown={(e) => keyDown(e, id)}` (Alt+ArrowUp/Down moves one place, never from a text field) and
 *  `data-drag-invalid={refusedId === id ? '' : undefined}`; `{...rowMarks(index)}` on each row.
 *  A handle that also acts on a click adds `onClickCapture={clickCapture}`.
 *  Only a primary pointer starts a drag, and until that ends no other pointer has a say in it.
 *  Escape, the window losing focus or the handle losing its capture cancels a drag. Once the pointer moves the
 *  handle captures it and carries data-dragging="true", so a handle marked data-drag-handle
 *  (drag-feedback.css) keeps the grabbing cursor wherever the pointer goes, and the list carries
 *  data-reordering-list. */
type Landing = {
  to: number;
  refused: boolean; // letting go here changes nothing
};
type Point = { clientX: number; clientY: number };
type DragState = Landing & {
  id: string;
  from: number;
  startX: number;
  startY: number;
  moved: boolean;
  pointerId: number;
  hold: boolean; // a touch or pen press that lifts by the long-press, not by moving
};
const DRAG_THRESHOLD_PX = 4;

/** Where the list and its rows stood when last read, and what told that they stand there still. */
type Layout = { ids: readonly string[]; scrollTop: number; list: DOMRect; rows: DOMRect[] };

/** The marks one row carries (drag-feedback.css). */
export type ReorderRowMarks = {
  'data-drop-line': 'row';
  'data-reordering'?: 'true';
  'data-drop-position'?: 'before' | 'after';
};

export type PointerReorderOptions = {
  /** The rows' ids in display order; null while the list loads. */
  ids: readonly string[] | null;
  /** No drag starts or commits and Alt+Arrow moves nothing while true. */
  disabled?: boolean;
  /** Moves the row at `from` to `to`, another place. */
  onReorder(from: number, to: number): void;
  /** Whether the row at `from` may stand at `to` (default: always). */
  accepts?(from: number, to: number): boolean;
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
  accepts,
  rowSelector = 'li',
  ignore = 'input, textarea, select',
  touch = false,
}: PointerReorderOptions) {
  const [drag, setDrag] = useState<DragState | null>(null);
  const listRef = useRef<List>(null);
  const gesture = useRef<DragState | null>(null);
  const handle = useRef<HTMLElement | null>(null);
  const captured = useRef<{ pointerId: number; onLost(event: Event): void } | null>(null);
  const card = useRef<DragLift | null>(null);
  const layout = useRef<Layout | null>(null);
  const frame = useRef(0);
  const unfollow = useRef<(() => void) | null>(null);
  // The last press on a handle became a drag.
  const dragged = useRef(false);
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
    if (!event.currentTarget.closest(rowSelector)) return;
    handle.current = event.currentTarget;
    gesture.current = {
      id,
      from: index,
      to: index,
      refused: false,
      startX: event.clientX,
      startY: event.clientY,
      moved: false,
      pointerId: event.pointerId,
      hold: byTouch && touch === 'hold',
    };
    // On the window: a quick pull is off a low handle before it has gone far enough to lift, and capturing the press
    // itself would take the click from a control on the handle.
    unfollow.current?.();
    window.addEventListener('pointermove', followMove, true);
    window.addEventListener('pointerup', followEnd, true);
    window.addEventListener('pointercancel', followCancel, true);
    // A release outside the window (Alt+Tab with the button down) never reaches it.
    window.addEventListener('blur', followBlur);
    unfollow.current = () => {
      window.removeEventListener('pointermove', followMove, true);
      window.removeEventListener('pointerup', followEnd, true);
      window.removeEventListener('pointercancel', followCancel, true);
      window.removeEventListener('blur', followBlur);
    };
  };
  // The handle is captured only now, so a press that never lifts stays a click on what it pressed.
  // False when the pointer is gone and cannot be captured: its gesture is over.
  const lift = (state: DragState): boolean => {
    const held = handle.current;
    const row = held?.closest<HTMLElement>(rowSelector);
    if (!held || !row) return false;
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
    listRef.current?.setAttribute('data-reordering-list', '');
    window.getSelection()?.removeAllRanges();
    card.current = liftItem(row, { clientX: state.startX, clientY: state.startY });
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
  /** The rows' boxes, read again only once the list has moved, scrolled, changed size or holds other rows. */
  const layoutOf = (list: HTMLElement, shown: readonly string[]): Layout => {
    const box = list.getBoundingClientRect();
    const { scrollTop } = list;
    const known = layout.current;
    if (
      known &&
      known.scrollTop === scrollTop &&
      (['left', 'top', 'width', 'height'] as const).every((side) => known.list[side] === box[side]) &&
      known.ids.length === shown.length &&
      known.ids.every((id, index) => id === shown[index])
    )
      return known;
    const rows = [...list.children].filter((child) => child.matches(rowSelector));
    layout.current = { ids: shown, scrollTop, list: box, rows: rows.map((row) => row.getBoundingClientRect()) };
    return layout.current;
  };
  /** Where the row lands if let go at the pointer: past every row the pointer has reached. */
  const landingAt = (from: number, { clientX, clientY }: Point): Landing => {
    if (!ids || !listRef.current) return { to: from, refused: true };
    const { list: sides, rows: boxes } = layoutOf(listRef.current, ids);
    let to = from;
    while (to + 1 < boxes.length && clientY >= boxes[to + 1].top) to += 1;
    while (to > 0 && clientY < boxes[to - 1].bottom) to -= 1;
    const off =
      clientX < sides.left ||
      clientX > sides.right ||
      clientY < boxes[0].top ||
      clientY > boxes[boxes.length - 1].bottom;
    return { to, refused: off || (to !== from && accepts?.(from, to) === false) };
  };
  const followMove = useStableCallback((event: PointerEvent) => {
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
    const at: Point = { clientX: event.clientX, clientY: event.clientY };
    if (!state.moved) {
      if (Math.abs(at.clientY - state.startY) <= DRAG_THRESHOLD_PX) return;
      if (!lift(state)) return;
      Object.assign(state, landingAt(state.from, at));
      setDrag({ ...state });
    }
    card.current?.move(at.clientX, at.clientY);
    cancelAnimationFrame(frame.current);
    frame.current = requestAnimationFrame(() => {
      const landing = landingAt(state.from, at);
      if (landing.to === state.to && landing.refused === state.refused) return;
      Object.assign(state, landing);
      setDrag({ ...state });
    });
  });
  /** Drops the gesture; an event of a pointer other than its own changes nothing. */
  const clearGesture = (event?: { pointerId: number }) => {
    if (event && event.pointerId !== gesture.current?.pointerId) return;
    if (handle.current && captured.current) {
      handle.current.removeEventListener('lostpointercapture', captured.current.onLost);
      try {
        handle.current.releasePointerCapture(captured.current.pointerId);
      } catch {
        /* already released */
      }
    }
    captured.current = null;
    unfollow.current?.();
    unfollow.current = null;
    cancelAnimationFrame(frame.current);
    layout.current = null;
    card.current?.end();
    card.current = null;
    if (handle.current) delete handle.current.dataset.dragging;
    listRef.current?.removeAttribute('data-reordering-list');
    handle.current = null;
    gesture.current = null;
    setDrag(null);
  };
  const followCancel = useStableCallback((event: PointerEvent) => clearGesture(event));
  const followBlur = useStableCallback(() => clearGesture());
  const followEnd = useStableCallback((event: PointerEvent) => {
    const state = gesture.current;
    if (!state || event.pointerId !== state.pointerId) return;
    const { from, moved } = state;
    // Read here, not on the frame the last move still waits for.
    const { to, refused } = moved ? landingAt(from, event) : state;
    clearGesture();
    if (moved && !disabled && !refused && to !== from) onReorder(from, to);
  });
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
    if (from < 0 || to < 0 || to >= ids.length || accepts?.(from, to) === false) return;
    onReorder(from, to);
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
    // A handle taken out of the document mid-drag loses the pointer to the document itself.
    const onOrphaned = (event: PointerEvent) => {
      if (event.target === document) clearGesture(event);
    };
    // Window capture runs ahead of Settings' own Escape (document capture), which would close the page under the drag.
    window.addEventListener('keydown', onKey, true);
    document.addEventListener('lostpointercapture', onOrphaned);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      document.removeEventListener('lostpointercapture', onOrphaned);
    };
  }, [dragging]);
  useEffect(
    () => () => {
      unfollow.current?.();
      cancelAnimationFrame(frame.current);
      card.current?.end();
    },
    []
  );
  const rowMarks = (index: number): ReorderRowMarks => {
    if (drag && index === drag.from) return { 'data-drop-line': 'row', 'data-reordering': 'true' };
    if (!drag || disabled || drag.refused || index !== drag.to) return { 'data-drop-line': 'row' };
    return { 'data-drop-line': 'row', 'data-drop-position': drag.to > drag.from ? 'after' : 'before' };
  };
  return {
    listRef,
    beginDrag,
    holdDrag,
    clickCapture,
    keyDown,
    rowMarks,
    /** The held row, while the pointer is where a release changes nothing for being refused. */
    refusedId: drag?.refused ? drag.id : null,
  };
}
