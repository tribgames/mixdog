import {
  type DragEvent as ReactDragEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { dropKeepsPlace, onDragOutside } from './drag-feedback';
import { liftNativeDrag } from './drag-lift';

const DRAG_EDGE_SCROLL_ZONE = 48;
const DRAG_EDGE_SCROLL_MAX_STEP = 18;

export function dragEdgeScrollDelta(clientY: number, top: number, bottom: number): number {
  if (bottom <= top) return 0;
  if (clientY < top + DRAG_EDGE_SCROLL_ZONE) {
    const pressure = Math.min(1, Math.max(0, (top + DRAG_EDGE_SCROLL_ZONE - clientY) / DRAG_EDGE_SCROLL_ZONE));
    return pressure ? -Math.max(1, Math.ceil(DRAG_EDGE_SCROLL_MAX_STEP * pressure)) : 0;
  }
  if (clientY > bottom - DRAG_EDGE_SCROLL_ZONE) {
    const pressure = Math.min(1, Math.max(0, (clientY - (bottom - DRAG_EDGE_SCROLL_ZONE)) / DRAG_EDGE_SCROLL_ZONE));
    return pressure ? Math.max(1, Math.ceil(DRAG_EDGE_SCROLL_MAX_STEP * pressure)) : 0;
  }
  return 0;
}

/** -1 / +1 for Alt+ArrowUp / Alt+ArrowDown (the event is claimed), else 0. */
export function altArrowDelta(event: ReactKeyboardEvent<HTMLElement>): -1 | 0 | 1 {
  if (!event.altKey || !['ArrowUp', 'ArrowDown'].includes(event.key)) return 0;
  event.preventDefault();
  return event.key === 'ArrowUp' ? -1 : 1;
}

function verticalScrollContainer(element: HTMLElement): HTMLElement | null {
  const rail = element.closest<HTMLElement>('.session-sidebar-scroll');
  if (rail && rail.scrollHeight > rail.clientHeight) return rail;
  let node = element.parentElement;
  while (node) {
    const overflowY = window.getComputedStyle(node).overflowY;
    if (/(auto|scroll)/.test(overflowY) && node.scrollHeight > node.clientHeight) return node;
    node = node.parentElement;
  }
  return null;
}

function readOrder(storageKey: string): string[] {
  try {
    const value = JSON.parse(window.localStorage.getItem(storageKey) || '[]');
    return Array.isArray(value) ? value.filter((id): id is string => typeof id === 'string') : [];
  } catch {
    return [];
  }
}

/** `known` (the saved order, only current ids) with each id of `ids` it lacks
 *  placed right after the nearest id ahead of it in `ids`, or first when none
 *  is ahead of it. */
export function mergeNewAtDefault(known: readonly string[], ids: readonly string[]): string[] {
  const merged = [...known];
  ids.forEach((id, index) => {
    if (merged.includes(id)) return;
    const before = ids
      .slice(0, index)
      .reverse()
      .find((candidate) => merged.includes(candidate));
    merged.splice(before === undefined ? 0 : merged.indexOf(before) + 1, 0, id);
  });
  return merged;
}

/** While a row drag runs over a scroll container, scrolls it when the pointer
 *  nears its top or bottom edge. Only follows the pointer: whether a position
 *  takes the drop (dropEffect) stays with the target under it, so a gap shows
 *  the no-drop cursor. `startEdgeScroll(null)` follows nothing. */
function useDragEdgeScroll() {
  const scrollNodeRef = useRef<HTMLElement | null>(null);
  const dragClientYRef = useRef<number | null>(null);
  const scrollFrameRef = useRef<number | null>(null);

  const runEdgeScroll = useCallback(() => {
    scrollFrameRef.current = null;
    const node = scrollNodeRef.current;
    const clientY = dragClientYRef.current;
    if (!node || clientY === null) return;
    const bounds = node.getBoundingClientRect();
    const delta = dragEdgeScrollDelta(clientY, bounds.top, bounds.bottom);
    if (!delta) return;
    const previous = node.scrollTop;
    node.scrollTop += delta;
    if (node.scrollTop !== previous) {
      scrollFrameRef.current = window.requestAnimationFrame(runEdgeScroll);
    }
  }, []);

  const handleDocumentDragOver = useCallback(
    (event: globalThis.DragEvent) => {
      const node = scrollNodeRef.current;
      if (!node) return;
      const bounds = node.getBoundingClientRect();
      const insideExpandedEdge =
        event.clientX >= bounds.left &&
        event.clientX <= bounds.right &&
        event.clientY >= bounds.top - DRAG_EDGE_SCROLL_ZONE &&
        event.clientY <= bounds.bottom + DRAG_EDGE_SCROLL_ZONE;
      dragClientYRef.current = insideExpandedEdge ? event.clientY : null;
      if (!insideExpandedEdge) return;
      if (scrollFrameRef.current === null) {
        scrollFrameRef.current = window.requestAnimationFrame(runEdgeScroll);
      }
    },
    [runEdgeScroll]
  );

  const stopEdgeScroll = useCallback(() => {
    document.removeEventListener('dragover', handleDocumentDragOver);
    if (scrollFrameRef.current !== null) {
      window.cancelAnimationFrame(scrollFrameRef.current);
      scrollFrameRef.current = null;
    }
    scrollNodeRef.current = null;
    dragClientYRef.current = null;
  }, [handleDocumentDragOver]);

  useEffect(() => stopEdgeScroll, [stopEdgeScroll]);

  const startEdgeScroll = useCallback(
    (node: HTMLElement | null) => {
      scrollNodeRef.current = node;
      if (node) document.addEventListener('dragover', handleDocumentDragOver);
    },
    [handleDocumentDragOver]
  );
  return { startEdgeScroll, stopEdgeScroll };
}

export function usePersistedListOrder(
  storageKey: string,
  ids: readonly string[],
  options: {
    /** A selector inside the drop target whose midpoint splits before/after
     *  (e.g. a section's heading), so a tall target reorders as soon as the
     *  pointer crosses its heading instead of its whole body's middle. */
    dropAnchor?: string;
    /** Caller owns ordering and persistence: `ids` is the displayed order and a
     *  drop or a keyboard move reports the reordered ids here instead of
     *  writing `storageKey`. */
    onCommit?(next: string[], sourceId: string): void;
    /** Whether `sourceId` may drop on `targetId` (default: always). A keyboard
     *  move steps over the ids it may not. */
    accepts?(sourceId: string, targetId: string): boolean;
    /** An id the saved order lacks goes to its default place beside its
     *  neighbour in `ids` instead of last (mergeNewAtDefault). */
    placeNewAtDefault?: boolean;
  } = {}
) {
  const { dropAnchor, onCommit, accepts, placeNewAtDefault } = options;
  const [storedOrder, setStoredOrder] = useState<string[]>(() => (onCommit ? [] : readOrder(storageKey)));
  const [draggingId, setDraggingId] = useState('');
  const [dropTarget, setDropTarget] = useState<{ id: string; position: 'before' | 'after' } | null>(null);
  const draggingIdRef = useRef('');
  const dropElementRef = useRef<HTMLElement | null>(null);
  const { startEdgeScroll, stopEdgeScroll } = useDragEdgeScroll();
  useEffect(() => {
    if (!draggingId) return;
    return onDragOutside(
      () => dropElementRef.current,
      () => setDropTarget(null)
    );
  }, [draggingId]);
  // Whether the caller owns the order, not its callback: that one is made anew each render.
  const owned = onCommit !== undefined;
  const orderedIds = useMemo(() => {
    if (owned) return [...ids];
    const available = new Set(ids);
    const known = storedOrder.filter((id) => available.has(id));
    const knownSet = new Set(known);
    if (!placeNewAtDefault) return [...known, ...ids.filter((id) => !knownSet.has(id))];
    return mergeNewAtDefault(known, ids);
  }, [ids, storedOrder, owned, placeNewAtDefault]);

  const finishDrag = () => {
    stopEdgeScroll();
    draggingIdRef.current = '';
    setDraggingId('');
    setDropTarget(null);
  };

  const commit = (next: string[], sourceId: string) => {
    if (onCommit) {
      onCommit(next, sourceId);
      return;
    }
    setStoredOrder(next);
    try {
      window.localStorage.setItem(storageKey, JSON.stringify(next));
    } catch {
      /* list order is a convenience only */
    }
  };

  /** Moves `id` one place (-1 up, +1 down) past the next id it may drop on; false when there is none. */
  const move = (id: string, delta: -1 | 1): boolean => {
    const from = orderedIds.indexOf(id);
    if (from < 0) return false;
    let to = from + delta;
    while (orderedIds[to] !== undefined && accepts?.(id, orderedIds[to]) === false) to += delta;
    if (orderedIds[to] === undefined) return false;
    const next = orderedIds.filter((entry) => entry !== id);
    next.splice(to, 0, id);
    commit(next, id);
    return true;
  };

  /** Whether a drop there does anything: refused ones and those that leave the list as it shows are not marked. */
  const takesDrop = (sourceId: string, id: string, position: 'before' | 'after'): boolean => {
    if (accepts?.(sourceId, id) === false) return false;
    const shown = orderedIds.filter((entry) => entry === sourceId || accepts?.(sourceId, entry) !== false);
    return !dropKeepsPlace(shown, sourceId, id, position);
  };

  /** Spread on the item that is dragged: `draggable`, its handle mark
   *  (data-drag-handle, drag-feedback.css) and the keyboard path go on the
   *  grip, the rest on the drop target (often the same element), which is what
   *  the drag lifts: a section or folder goes with its rows. */
  const getReorderProps = (id: string) => ({
    draggable: true,
    'data-drag-handle': '',
    'aria-keyshortcuts': 'Alt+ArrowUp Alt+ArrowDown',
    // Capture, so a row's own onKeyDown (its menu key) stays its own.
    onKeyDownCapture: (event: ReactKeyboardEvent<HTMLElement>) => {
      const focused = event.target as HTMLElement;
      if (focused.closest('input, textarea, [contenteditable="true"]')) return;
      const delta = altArrowDelta(event);
      if (!delta || !move(id, delta)) return;
      // The moved row is re-inserted into the list, which takes its focus.
      window.setTimeout(() => focused.focus(), 0);
    },
    'data-drop-line': 'row',
    'data-reordering': draggingId === id ? 'true' : undefined,
    'data-drop-position': dropTarget?.id === id ? dropTarget.position : undefined,
    onDragStart: (event: ReactDragEvent<HTMLElement>) => {
      stopEdgeScroll();
      draggingIdRef.current = id;
      setDraggingId(id);
      // A row taken out of the document mid-drag still gets the native dragend, which never reaches React's root listener.
      event.currentTarget.addEventListener('dragend', finishDrag, { once: true });
      startEdgeScroll(verticalScrollContainer(event.currentTarget));
      event.dataTransfer.effectAllowed = 'move';
      event.dataTransfer.setData('text/plain', id);
      const item = event.currentTarget.closest<HTMLElement>('[data-drop-line]');
      liftNativeDrag(event.nativeEvent, item ?? event.currentTarget);
    },
    onDragOver: (event: ReactDragEvent<HTMLElement>) => {
      const sourceId = draggingIdRef.current;
      if (!sourceId) return;
      const anchor = (dropAnchor && event.currentTarget.querySelector(dropAnchor)) || event.currentTarget;
      const bounds = anchor.getBoundingClientRect();
      const position = event.clientY < bounds.top + bounds.height / 2 ? 'before' : 'after';
      if (!takesDrop(sourceId, id, position)) {
        setDropTarget(null);
        return;
      }
      event.preventDefault();
      event.dataTransfer.dropEffect = 'move';
      dropElementRef.current = event.currentTarget;
      setDropTarget((current) => (current?.id === id && current.position === position ? current : { id, position }));
    },
    onDrop: (event: ReactDragEvent<HTMLElement>) => {
      event.preventDefault();
      const sourceId = draggingIdRef.current || event.dataTransfer.getData('text/plain');
      const position = dropTarget?.id === id ? dropTarget.position : 'before';
      if (!sourceId || sourceId === id || !orderedIds.includes(sourceId) || accepts?.(sourceId, id) === false) {
        finishDrag();
        return;
      }
      const next = orderedIds.filter((entry) => entry !== sourceId);
      const targetIndex = next.indexOf(id);
      if (targetIndex >= 0) {
        next.splice(targetIndex + (position === 'after' ? 1 : 0), 0, sourceId);
        commit(next, sourceId);
      }
      finishDrag();
    },
    onDragEnd: finishDrag,
  });

  return { orderedIds, getReorderProps, move };
}
