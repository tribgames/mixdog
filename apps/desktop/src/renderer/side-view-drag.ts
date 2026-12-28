// A side view held by its icon or by its title: which half of which part it would take, and what letting go does. The
// parts stand in columns (the left sidebar's group, each pane's side panel). They are found by where the pointer is, not
// by what lies under it: an attached terminal draws over its part from elsewhere in the page.
import { type RefObject, useLayoutEffect } from 'react';
import { liftNativeDrag } from './drag-lift';
import { isSideViewAttached, SESSION_PART, type SideViewSpot } from './side-view-groups';
import { partsOf } from './side-view-split';
import type { SideViewArrangement } from './side-view-title';
import type { WorkbenchSideViewId } from './workbench-side-view-model';

const SIDE_VIEW_MIME = 'application/x-mixdog-side-view';

interface SideViewColumn extends Pick<SideViewSpot, 'host' | 'leafId'> {
  /** Its direct children marked `data-side-part` are the parts. */
  element: HTMLElement;
  /** Brings its pane to the front. */
  focus?(): void;
}

export interface SideViewDrop {
  column: SideViewColumn;
  spot: SideViewSpot;
  /** The half it would take, and the edge of that half along the part's middle. */
  half: { left: number; top: number; width: number; height: number };
  edge: 'top' | 'bottom';
}

const columns = new Set<SideViewColumn>();
let arrangement: SideViewArrangement | null = null;
let release: (() => void) | null = null;

/** The arrangement the drags of this window change. */
export function useSideViewDrags(current: SideViewArrangement | null): void {
  useLayoutEffect(() => {
    arrangement = current;
    return () => {
      arrangement = null;
    };
  }, [current]);
}

/** Lets views be dropped among the parts of `column` while `open`. */
export function useSideViewColumn(
  column: RefObject<HTMLElement | null>,
  { host, leafId = '', open, focus }: Omit<SideViewColumn, 'element' | 'leafId'> & { leafId?: string; open: boolean }
): void {
  useLayoutEffect(() => {
    const element = column.current;
    if (!open || !element) return undefined;
    const entry: SideViewColumn = { host, leafId, element, focus };
    columns.add(entry);
    return () => {
      columns.delete(entry);
    };
  }, [column, host, leafId, open, focus]);
}

/** A view that letting go at this point would take out. */
export interface ReturningSideView {
  id: WorkbenchSideViewId;
  x: number;
  y: number;
}

let showReturn: ((view: ReturningSideView | null) => void) | null = null;

/** Tells the activity rail, which shows the place such a view goes back to, of the one that is held; null once none is. */
export function useSideViewReturn(show: (view: ReturningSideView | null) => void): void {
  useLayoutEffect(() => {
    showReturn = show;
    return () => {
      showReturn = null;
    };
  }, [show]);
}

function columnAt(x: number, y: number): SideViewColumn | undefined {
  return [...columns].find(({ element }) => {
    const box = element.getBoundingClientRect();
    return x >= box.left && x < box.right && y >= box.top && y < box.bottom;
  });
}

/** Where letting go at `y` puts a view: over or under the part there, always under the session sections. */
function dropIn(column: SideViewColumn, y: number): SideViewDrop | null {
  const parts = partsOf(column.element);
  const boxes = parts.map((part) => part.getBoundingClientRect());
  const index = Math.max(
    0,
    boxes.findLastIndex((box) => y >= box.top)
  );
  const box = boxes[index];
  if (!box) return null;
  const idAt = (at: number) => (parts[at]?.dataset.sidePart as WorkbenchSideViewId | undefined) ?? null;
  const sections = parts[index].dataset.sidePart === SESSION_PART;
  const across = column.element.getBoundingClientRect();
  const middle = (box.top + box.bottom) / 2;
  const under = sections || y >= middle;
  const target = sections ? idAt(index + 1) : idAt(index);
  const placement = under && !(sections && target) ? 'after' : 'before';
  return {
    column,
    spot: { host: column.host, leafId: column.leafId, target, placement },
    half: { left: across.left, top: under ? middle : box.top, width: across.width, height: box.height / 2 },
    edge: under ? 'top' : 'bottom',
  };
}

let mark: HTMLElement | null = null;

export function markSideViewDrop(drop: SideViewDrop | null): void {
  if (!drop) {
    mark?.remove();
    mark = null;
    return;
  }
  const { spot, half, edge } = drop;
  if (!mark) {
    mark = document.createElement('div');
    mark.className = 'side-view-drop';
  }
  mark.dataset.dropEdge = edge;
  for (const side of ['left', 'top', 'width', 'height'] as const) mark.style[side] = `${half[side]}px`;
  // Last: the copy of the mark over what is held is drawn again when this changes (drag-lift.ts).
  mark.dataset.dropSlot = `${spot.host}-${spot.leafId}-${spot.target ?? ''}-${edge}`;
  if (!mark.isConnected) document.body.append(mark);
}

/** Where the side panel takes the attachable `id` at the point, for a drag of its window; `land` puts it there. */
export function sidePanelDropAt(
  id: WorkbenchSideViewId,
  x: number,
  y: number
): { drop: SideViewDrop; land(): void } | null {
  const now = arrangement;
  const column = columnAt(x, y);
  if (!now || column?.host !== 'panel') return null;
  const drop = dropIn(column, y);
  if (!drop) return null;
  const moves = now.canPlace(id, drop.spot);
  if (!moves && !isSideViewAttached(now.layout, id)) return null;
  return {
    drop,
    land: () => {
      if (moves) now.place(id, drop.spot);
      column.focus?.();
    },
  };
}

/** Starts the drag of `id` that `event`, its dragstart, begins. `picture` is what follows the pointer; `source` is dimmed
 *  meanwhile. An attached view held by its `title` is taken out where it is let go outside every column. `signal` calls the
 *  drag off. */
export function holdSideView(
  event: DragEvent,
  {
    id,
    by,
    picture,
    source = picture,
    signal,
  }: {
    id: WorkbenchSideViewId;
    by: 'icon' | 'title';
    picture: HTMLElement;
    source?: HTMLElement;
    signal?: AbortSignal;
  }
): void {
  release?.();
  const transfer = event.dataTransfer;
  if (transfer) {
    transfer.effectAllowed = 'move';
    transfer.setData(SIDE_VIEW_MIME, id);
  }
  liftNativeDrag(event, picture);
  if (!arrangement) return;
  source.setAttribute('data-reordering', 'true');
  /** What letting go there does, null for nothing; undefined where the drag is not this one's (the rail, the page). */
  const landing = (over: DragEvent): { drop: SideViewDrop | null; land(): void } | null | undefined => {
    const now = arrangement;
    if (!now) return undefined;
    const column = columnAt(over.clientX, over.clientY);
    if (column) {
      const drop = dropIn(column, over.clientY);
      if (!drop || !now.canPlace(id, drop.spot)) return null;
      return {
        drop,
        land: () => {
          now.place(id, drop.spot);
          column.focus?.();
        },
      };
    }
    // The left has it in its own place while the side panel it was moved to has no room.
    const moved = now.sideOf(id) === 'panel' || isSideViewAttached(now.layout, id);
    if (by === 'icon' || !moved) return undefined;
    return { drop: null, land: () => now.takeOut(id) };
  };
  const claim = (over: DragEvent): ReturnType<typeof landing> => {
    const next = landing(over);
    markSideViewDrop(next?.drop ?? null);
    showReturn?.(next && !next.drop ? { id, x: over.clientX, y: over.clientY } : null);
    if (next === undefined) return next;
    // Also where it is refused: what lies there (a text field, a file drop) does not take it instead.
    over.preventDefault();
    over.stopPropagation();
    if (over.dataTransfer) over.dataTransfer.dropEffect = next ? 'move' : 'none';
    return next;
  };
  const onDrop = (over: DragEvent) => {
    const next = claim(over);
    end();
    next?.land();
  };
  // The rail's mark moves other cells under a resting pointer: let go before the next dragover, the drop would be refused.
  const onEnter = (enter: DragEvent) => {
    if (landing(enter)) enter.preventDefault();
  };
  const unmark = () => {
    markSideViewDrop(null);
    showReturn?.(null);
  };
  const onLeave = (left: DragEvent) => {
    if (!left.relatedTarget) unmark();
  };
  const origin = event.target as EventTarget;
  const end = () => {
    release = null;
    unmark();
    source.removeAttribute('data-reordering');
    window.removeEventListener('dragover', claim, true);
    window.removeEventListener('dragenter', onEnter, true);
    window.removeEventListener('dragleave', onLeave, true);
    window.removeEventListener('drop', onDrop, true);
    origin.removeEventListener('dragend', end);
    signal?.removeEventListener('abort', end);
  };
  release = end;
  window.addEventListener('dragover', claim, true);
  window.addEventListener('dragenter', onEnter, true);
  window.addEventListener('dragleave', onLeave, true);
  window.addEventListener('drop', onDrop, true);
  origin.addEventListener('dragend', end);
  signal?.addEventListener('abort', end);
}
