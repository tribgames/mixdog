import {
  Fragment,
  memo,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type DragEvent as ReactDragEvent,
  type ReactNode,
  type RefObject,
} from 'react';
import type { LucideIcon } from 'lucide-react';
import { drawerCommitIsInstant, usePhoneDrawerReach } from './session-sidebar-drawer-inert';
import { usePhoneSurfaceMarked } from './mobile-surface';
import {
  DESKTOP_SIDEBAR_DEFAULT_WIDTH,
  DESKTOP_SIDEBAR_MIN_WIDTH,
  DESKTOP_UTILITY_DOCK_DEFAULT_WIDTH,
  DESKTOP_UTILITY_DOCK_MIN_WIDTH,
} from '../shared/window-layout';
import { t } from './i18n';
import { cancelLayoutFrame, scheduleLayoutFrame } from './interaction-frame-scheduler';
import { useResizeGesture } from './resize-gesture';
import { useDockIconVisibility } from './dock-icon-visibility';
import {
  isViewId,
  type WorkbenchSide,
  type WorkbenchSideTitleDragProps,
  type WorkbenchSideViewGroup,
  type WorkbenchSideViewId,
  type WorkbenchSideViewPlacement,
} from './workbench-side-view-model';
export {
  discardLayoutForPaneBoundRight,
  initialActiveWorkbenchSideViews,
  moveWorkbenchSideGroup,
  moveWorkbenchSideView,
  normalizeWorkbenchSideViewLayout,
  pinnedRailViews,
  useWorkbenchSideViewLayout,
} from './workbench-side-view-model';
export type {
  WorkbenchSide,
  WorkbenchSideTitleDragProps,
  WorkbenchSideViewGroup,
  WorkbenchSideViewId,
  WorkbenchSideViewPlacement,
} from './workbench-side-view-model';

const WORKBENCH_SIDE_VIEW_MIME = 'application/x-mixdog-side-view';
const WORKBENCH_SIDE_GROUP_MIME = 'application/x-mixdog-side-group';

export interface WorkbenchSideViewDescriptor {
  id: WorkbenchSideViewId;
  label: string;
  /** Header title when it should read shorter than the capability name. */
  title?: string;
  tooltip?: string;
  icon: LucideIcon;
  onPrefetch?(): void;
  /** Runs when the rail selects this view, besides showing its panel (Studio
   *  brings its tab forward in the centre). `folding`: the click folds the drawer on this view, already shown. */
  onActivate?(folding: boolean): void;
}

type WorkbenchSideDragPayload = {
  type: 'group' | 'view';
  id: WorkbenchSideViewId;
};

type WorkbenchSideMove = (
  sourceId: WorkbenchSideViewId,
  targetSide: WorkbenchSide,
  targetRoot: WorkbenchSideViewId | null,
  placement: WorkbenchSideViewPlacement
) => void;

type BarDrop = { root: WorkbenchSideViewId; placement: 'before' | 'after' };

/** Alt with these moves an icon one place back, then forward, along its bar. */
const barMoveKeys: Record<'vertical' | 'horizontal', readonly string[]> = {
  vertical: ['ArrowUp', 'ArrowDown'],
  horizontal: ['ArrowLeft', 'ArrowRight'],
};

let activeWorkbenchSideDrag: WorkbenchSideDragPayload | null = null;

/** The drag carries a side group or view this layout can seat. */
function carriesSideDrag(event: ReactDragEvent<HTMLElement>): boolean {
  const types = Array.from(event.dataTransfer.types);
  return types.includes(WORKBENCH_SIDE_GROUP_MIME) || types.includes(WORKBENCH_SIDE_VIEW_MIME);
}

function dragPayload(event: ReactDragEvent<HTMLElement>): WorkbenchSideDragPayload | null {
  const group = event.dataTransfer.getData(WORKBENCH_SIDE_GROUP_MIME);
  if (isViewId(group)) return { type: 'group', id: group };
  const view = event.dataTransfer.getData(WORKBENCH_SIDE_VIEW_MIME);
  return isViewId(view) ? { type: 'view', id: view } : activeWorkbenchSideDrag;
}

/** Seats the dragged group or view, then ends the drag. */
function dropSidePayload(
  payload: WorkbenchSideDragPayload,
  side: WorkbenchSide,
  targetRoot: WorkbenchSideViewId | null,
  placement: WorkbenchSideViewPlacement,
  onMoveGroup: WorkbenchSideMove,
  onMoveView: WorkbenchSideMove
): void {
  if (payload.type === 'group') onMoveGroup(payload.id, side, targetRoot, placement);
  else onMoveView(payload.id, side, targetRoot, placement);
  activeWorkbenchSideDrag = null;
}

export function setWorkbenchSideIconDragImage(event: ReactDragEvent<HTMLButtonElement>): void {
  const dragImage = event.currentTarget.cloneNode(true) as HTMLButtonElement;
  const bounds = event.currentTarget.getBoundingClientRect();
  dragImage.className = 'workbench-side-icon-drag-image';
  dragImage.removeAttribute('aria-current');
  dragImage.removeAttribute('data-drop-position');
  dragImage.style.width = `${bounds.width}px`;
  dragImage.style.height = `${bounds.height}px`;
  document.body.append(dragImage);
  event.dataTransfer.setDragImage(dragImage, 0, 0);
  window.setTimeout(() => dragImage.remove(), 0);
}

export function workbenchSidePaneDropSlot(paneCenters: readonly number[], pointerY: number): number {
  let slot = 0;
  while (slot < paneCenters.length && pointerY >= paneCenters[slot]) slot++;
  return slot;
}

export function workbenchSidePaneDropIsNoop(
  group: readonly WorkbenchSideViewId[],
  sourceType: 'group' | 'view',
  sourceId: WorkbenchSideViewId,
  slot: number
): boolean {
  if (sourceType === 'group') return group.includes(sourceId);
  const sourceIndex = group.indexOf(sourceId);
  return sourceIndex >= 0 && (slot === sourceIndex || slot === sourceIndex + 1);
}

export function workbenchSideBarDropPlacement(point: number, previous: 'before' | 'after' | null): 'before' | 'after' {
  if (point <= 0.4) return 'before';
  if (point > 0.6) return 'after';
  return previous ?? (point <= 0.5 ? 'before' : 'after');
}

export function workbenchSideBarDropTarget(
  items: readonly {
    root: WorkbenchSideViewId;
    start: number;
    end: number;
  }[],
  point: number,
  previous: BarDrop | null
): BarDrop | null {
  const first = items[0];
  if (!first) return null;
  if (point <= first.start) return { root: first.root, placement: 'before' };
  const last = items[items.length - 1];
  if (point >= last.end) return { root: last.root, placement: 'after' };

  for (let index = 0; index < items.length; index++) {
    const item = items[index];
    if (point >= item.start && point <= item.end) {
      return {
        root: item.root,
        placement: workbenchSideBarDropPlacement(
          (point - item.start) / Math.max(1, item.end - item.start),
          previous?.root === item.root ? previous.placement : null
        ),
      };
    }
    const next = items[index + 1];
    if (next && point > item.end && point < next.start) {
      return point <= (item.end + next.start) / 2
        ? { root: item.root, placement: 'after' }
        : { root: next.root, placement: 'before' };
    }
  }
  return { root: last.root, placement: 'after' };
}

/** The previous bar drop reused as the hysteresis hint for the next one: only
 *  the bar's own before/after placements qualify. */
function barDropHint(
  drop: { root: WorkbenchSideViewId; placement: WorkbenchSideViewPlacement } | null
): BarDrop | null {
  const placement = drop?.placement;
  return drop && (placement === 'before' || placement === 'after') ? { root: drop.root, placement } : null;
}

export function WorkbenchSideIconBar({
  side,
  groups,
  activeRoot,
  descriptors,
  orientation,
  onSelect,
  onMoveGroup,
  onMoveView,
}: {
  side: WorkbenchSide;
  groups: readonly WorkbenchSideViewGroup[];
  activeRoot: WorkbenchSideViewId | null;
  descriptors: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>;
  orientation: 'vertical' | 'horizontal';
  onSelect(id: WorkbenchSideViewId): void;
  onMoveGroup: WorkbenchSideMove;
  onMoveView: WorkbenchSideMove;
}) {
  const [drop, setDrop] = useState<{
    root: WorkbenchSideViewId;
    placement: WorkbenchSideViewPlacement;
  } | null>(null);
  const [source, setSource] = useState<WorkbenchSideViewId | null>(null);
  const barRef = useRef<HTMLDivElement | null>(null);
  const { isVisible } = useDockIconVisibility();
  const renderedGroups = groups.filter((group) => descriptors.has(group[0]) && isVisible(group[0]));
  // Only the left rail rearranges: the
  // pane-scoped right strip neither starts a drag nor accepts one.
  const movable = side === 'left';
  const acceptsDrag = (event: ReactDragEvent<HTMLElement>): boolean => movable && carriesSideDrag(event);
  const targetAt = (clientX: number, clientY: number, previous: BarDrop | null) => {
    const buttons = Array.from(barRef.current?.children ?? []) as HTMLButtonElement[];
    const items: Array<{
      root: WorkbenchSideViewId;
      start: number;
      end: number;
    }> = [];
    buttons.forEach((button, index) => {
      const root = renderedGroups[index]?.[0];
      if (!root) return;
      const bounds = button.getBoundingClientRect();
      items.push({
        root,
        start: orientation === 'vertical' ? bounds.top : bounds.left,
        end: orientation === 'vertical' ? bounds.bottom : bounds.right,
      });
    });
    return workbenchSideBarDropTarget(items, orientation === 'vertical' ? clientY : clientX, previous);
  };
  return (
    // biome-ignore lint/a11y/useSemanticElements: the bar ref, drag handlers and styles are typed and written for a <div>.
    <div
      ref={barRef}
      className={`workbench-side-icon-bar is-${orientation}`}
      role="navigation"
      aria-label={side === 'left' ? t('Sidebar') : t('Utility panel tabs')}
      onDragOver={(event) => {
        if (!acceptsDrag(event)) return;
        const target = targetAt(event.clientX, event.clientY, barDropHint(drop));
        setDrop(target);
        // A group let go beside itself stays put: the bar refuses it there.
        if (target && activeWorkbenchSideDrag?.type === 'group' && activeWorkbenchSideDrag.id === target.root) {
          event.dataTransfer.dropEffect = 'none';
          return;
        }
        event.preventDefault();
        event.dataTransfer.dropEffect = 'move';
      }}
      onDragLeave={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
          setDrop(null);
        }
      }}
      onDrop={(event) => {
        if (!movable) return;
        const payload = dragPayload(event);
        if (!payload) return;
        event.preventDefault();
        const target = targetAt(event.clientX, event.clientY, barDropHint(drop));
        dropSidePayload(payload, side, target?.root ?? null, target?.placement ?? 'after', onMoveGroup, onMoveView);
        setDrop(null);
        setSource(null);
      }}
    >
      {renderedGroups.map((group, index) => {
        const root = group[0];
        const descriptor = descriptors.get(root);
        if (!descriptor) return null;
        const Icon = descriptor.icon;
        const active = activeRoot !== null && group.includes(activeRoot);
        return (
          <button
            key={root}
            type="button"
            className={active ? 'active selected' : ''}
            data-side-view={root}
            aria-label={descriptor.label}
            aria-current={active ? 'page' : undefined}
            data-tooltip={descriptor.tooltip || descriptor.label}
            data-drop-position={drop?.root === root && source !== root ? drop.placement : undefined}
            data-drag-handle={movable ? '' : undefined}
            data-reordering={source === root ? 'true' : undefined}
            aria-keyshortcuts={movable ? barMoveKeys[orientation].map((key) => `Alt+${key}`).join(' ') : undefined}
            draggable={movable}
            onPointerEnter={descriptor.onPrefetch}
            onFocus={descriptor.onPrefetch}
            onPointerDown={(event) => {
              if (event.button === 0) descriptor.onPrefetch?.();
            }}
            onDragStart={(event) => {
              if (!movable) return;
              activeWorkbenchSideDrag = { type: 'group', id: root };
              event.dataTransfer.effectAllowed = 'move';
              event.dataTransfer.setData(WORKBENCH_SIDE_GROUP_MIME, root);
              event.dataTransfer.setData('text/plain', root);
              setWorkbenchSideIconDragImage(event);
              setSource(root);
            }}
            onDragEnd={() => {
              activeWorkbenchSideDrag = null;
              setDrop(null);
              setSource(null);
            }}
            onKeyDown={(event) => {
              const step = movable && event.altKey ? barMoveKeys[orientation].indexOf(event.key) : -1;
              const neighbour = step < 0 ? undefined : renderedGroups[index + (step ? 1 : -1)]?.[0];
              if (!neighbour) return;
              event.preventDefault();
              const button = event.currentTarget;
              onMoveGroup(root, side, neighbour, step ? 'after' : 'before');
              // The icon moved in the document, which drops focus: it keeps it.
              requestAnimationFrame(() => button.focus());
            }}
            onClick={() => onSelect(root)}
          >
            {/* Horizontal bars share the status island's 20px lucide tier;
                they looked thinner beside the status icons at a smaller size. */}
            <Icon size={orientation === 'vertical' ? 24 : 20} aria-hidden="true" />
          </button>
        );
      })}
    </div>
  );
}

interface WorkbenchSideSectionProps {
  id: WorkbenchSideViewId;
  active: boolean;
  /** Left-side panels hand their title bar a live drag handle; the pane-scoped
   *  right side hands it an inert one. */
  movable: boolean;
  sectioned: boolean;
  order: number;
  basis: number;
  /** See WorkbenchSidePanel's `hiddenKey`. */
  hiddenKey: string;
  children(active: boolean, titleDragProps: WorkbenchSideTitleDragProps): ReactNode;
}

function sameHiddenSection(previous: WorkbenchSideSectionProps, next: WorkbenchSideSectionProps): boolean {
  return (
    !previous.active &&
    !next.active &&
    previous.id === next.id &&
    previous.movable === next.movable &&
    previous.sectioned === next.sectioned &&
    previous.order === next.order &&
    previous.basis === next.basis &&
    previous.hiddenKey === next.hiddenKey
  );
}

const WorkbenchSideSection = memo(function WorkbenchSideSection({
  id,
  active,
  movable,
  sectioned,
  order,
  basis,
  children,
}: WorkbenchSideSectionProps) {
  const sectionRef = useRef<HTMLElement>(null);
  const titleDragProps = useMemo<WorkbenchSideTitleDragProps>(
    () => ({
      draggable: movable,
      onDragStart: (event) => {
        if (!movable) return;
        const drag: WorkbenchSideDragPayload = { type: 'view', id };
        activeWorkbenchSideDrag = drag;
        event.dataTransfer.effectAllowed = 'move';
        event.dataTransfer.setData(WORKBENCH_SIDE_VIEW_MIME, id);
        event.dataTransfer.setData('text/plain', id);
        event.dataTransfer.setDragImage(event.currentTarget, 0, 0);
        // After the browser has taken the title's picture: the view dims in place.
        requestAnimationFrame(() => {
          if (activeWorkbenchSideDrag === drag) sectionRef.current?.setAttribute('data-reordering', 'true');
        });
      },
      onDragEnd: () => {
        activeWorkbenchSideDrag = null;
        sectionRef.current?.removeAttribute('data-reordering');
      },
    }),
    [id, movable]
  );
  return (
    <section
      ref={sectionRef}
      className="workbench-side-section"
      style={
        {
          order,
          '--workbench-side-section-basis': `${basis}%`,
        } as React.CSSProperties
      }
      data-sectioned={sectioned ? 'true' : 'false'}
    >
      <div className="workbench-side-section-body">{children(active, titleDragProps)}</div>
    </section>
  );
}, sameHiddenSection);

const SIDE_PANEL_WIDTH_KEY: Record<WorkbenchSide, string> = {
  left: 'mixdog:session-sidebar-width',
  right: 'mixdog.desktop-utility-dock-width.v1',
};
const SIDE_PANEL_MIN_WIDTH: Record<WorkbenchSide, number> = {
  left: DESKTOP_SIDEBAR_MIN_WIDTH,
  right: DESKTOP_UTILITY_DOCK_MIN_WIDTH,
};
const SIDE_PANEL_DEFAULT_WIDTH: Record<WorkbenchSide, number> = {
  left: DESKTOP_SIDEBAR_DEFAULT_WIDTH,
  right: DESKTOP_UTILITY_DOCK_DEFAULT_WIDTH,
};
const SIDE_PANEL_MAX_WIDTH: Record<WorkbenchSide, number> = {
  left: 420,
  right: 560,
};

export function normalizeSideSplitSizes(value: unknown, count: number): number[] {
  if (count <= 0) return [];
  const equal = Array.from({ length: count }, () => 100 / count);
  if (!Array.isArray(value) || value.length !== count) return equal;
  const sizes = value.map(Number);
  if (sizes.some((size) => !Number.isFinite(size) || size <= 0)) return equal;
  const total = sizes.reduce((sum, size) => sum + size, 0);
  if (total <= 0) return equal;
  return sizes.map((size) => (size / total) * 100);
}

export function resizeSideSplitSizes(
  sizes: readonly number[],
  index: number,
  deltaPx: number,
  totalPx: number,
  minPx = 96
): number[] {
  if (index < 0 || index >= sizes.length - 1 || totalPx <= 0) return [...sizes];
  const next = normalizeSideSplitSizes(sizes, sizes.length);
  const firstPx = (next[index] / 100) * totalPx;
  const secondPx = (next[index + 1] / 100) * totalPx;
  const pairPx = firstPx + secondPx;
  const appliedMin = Math.min(minPx, pairPx / 2);
  const resizedFirst = Math.max(appliedMin, Math.min(pairPx - appliedMin, firstPx + deltaPx));
  next[index] = (resizedFirst / totalPx) * 100;
  next[index + 1] = ((pairPx - resizedFirst) / totalPx) * 100;
  return next;
}

/** Storage key of one group's section split ratios. */
function sideSplitKey(side: WorkbenchSide, group: readonly WorkbenchSideViewId[]): string {
  return `mixdog.desktop.side-view-split.${side}.${group.join('+')}.v1`;
}

/** The current roots when `next` names the same roots in the same order. */
function keepSameRoots(
  current: readonly WorkbenchSideViewId[],
  next: WorkbenchSideViewId[]
): readonly WorkbenchSideViewId[] {
  return next.length === current.length && next.every((id, index) => id === current[index]) ? current : next;
}

function readSideSplitSizes(key: string, count: number): number[] {
  try {
    return normalizeSideSplitSizes(JSON.parse(window.localStorage.getItem(key) || 'null'), count);
  } catch {
    return normalizeSideSplitSizes(null, count);
  }
}

export function nextRetainedWorkbenchSideRoots(
  groups: readonly WorkbenchSideViewGroup[],
  current: readonly WorkbenchSideViewId[],
  activeRoot: WorkbenchSideViewId | null
): WorkbenchSideViewId[] {
  const retained = new Set(current);
  const selectedRoot = groups.find((group) => activeRoot !== null && group.includes(activeRoot))?.[0] ?? groups[0]?.[0];
  if (selectedRoot) retained.add(selectedRoot);
  return groups
    .map((group) => group[0])
    .filter((root): root is WorkbenchSideViewId => Boolean(root) && retained.has(root));
}

interface WorkbenchSidePanelProps {
  side: WorkbenchSide;
  open: boolean;
  /** Narrow-band sheets slide; a responsive fold applies its state instantly. */
  motion?: 'animated' | 'instant';
  /** Closed but still displayed (`data-closing`) while its container's exit slide runs;
   *  hidden/inert/aria-hidden follow `open` at once. */
  exiting?: boolean;
  /** Pane-embedded panel: keeps the horizontal tabs header, skips the window
   *  sheet-band CSS and the idle pre-retain of every view. */
  embedded?: boolean;
  /** Width preference override; pane docks share one key across panes. */
  widthStorageKey?: string;
  /** Width clamp override; pane docks widen past the window panel ceiling
   *  because browser/diff surfaces need the room. */
  widthRange?: { min: number; max: number; initial: number };
  /** Controlled width (pane docks): the owner measures the pane and hands
   *  the clamped width down; the resize handle reports through onWidthDrag
   *  and the owner persists its own preference. */
  widthOverride?: number;
  /** 'preview' while dragging, 'commit' on release, 'cancel' when the gesture
   *  is aborted: the width then is only the rendered (possibly constrained)
   *  width at gesture start, so the owner restores its own snapshot instead. */
  onWidthDrag?(width: number, phase: 'preview' | 'commit' | 'cancel'): void;
  /** False drops the width resize edge (a pane dock docked below the chat
   *  fills the cell's width and resizes its height instead). */
  resizable?: boolean;
  /** Pane docks render ONE unit-wide header themselves,
   *  so the panel's own tab header stays off. */
  hideTabs?: boolean;
  groups: readonly WorkbenchSideViewGroup[];
  activeRoot: WorkbenchSideViewId | null;
  /** Persistent surface stack (browser/diff) kept mounted over the panel
   *  body — display:none would wedge a browser guest, so `surfacesActive`
   *  swaps the showing layer by z-index/opacity instead. */
  surfaces?: ReactNode;
  surfacesActive?: boolean;
  descriptors: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>;
  onSelect(id: WorkbenchSideViewId): void;
  onMoveGroup: WorkbenchSideMove;
  onMoveView: WorkbenchSideMove;
  renderView(id: WorkbenchSideViewId, active: boolean, titleDragProps: WorkbenchSideTitleDragProps): ReactNode;
  /** Hidden views keep their last render until shown; a change of this key
   *  renders them once more. A function keys each view on its own. */
  hiddenKey?: string | ((id: WorkbenchSideViewId) => string);
  /** Pinned under the shown destination, the same for every view. */
  footer?: ReactNode;
}

type PaneDrop = {
  targetRoot: WorkbenchSideViewId;
  placement: 'inside-before' | 'inside-after';
  slot: number;
  top: number;
  height: number;
  boundary: number;
};

/** Where a dragged view or group would land among the body's panes, or null
 *  when the drop changes nothing. */
function measurePaneDrop(
  body: HTMLElement,
  group: readonly WorkbenchSideViewId[],
  payload: WorkbenchSideDragPayload,
  event: ReactDragEvent<HTMLElement>
): PaneDrop | null {
  const panes = Array.from(body.children).filter(
    (child): child is HTMLElement => child instanceof HTMLElement && child.classList.contains('workbench-side-section')
  );
  if (panes.length !== group.length) return null;
  const bodyBounds = body.getBoundingClientRect();
  const paneBounds = panes.map((pane) => pane.getBoundingClientRect());
  const centers = paneBounds.map((bounds) => (bounds.top + bounds.bottom) / 2);
  const slot = workbenchSidePaneDropSlot(centers, event.clientY);
  if (workbenchSidePaneDropIsNoop(group, payload.type, payload.id, slot)) return null;
  const edges = [bodyBounds.top, ...centers, bodyBounds.bottom];
  const boundaries = [
    paneBounds[0].top,
    ...paneBounds.slice(0, -1).map((bounds, index) => (bounds.bottom + paneBounds[index + 1].top) / 2),
    paneBounds[paneBounds.length - 1].bottom,
  ];
  const top = Math.max(0, edges[slot] - bodyBounds.top);
  const height = Math.max(1, edges[slot + 1] - edges[slot]);
  return {
    targetRoot: slot === 0 ? group[0] : group[slot - 1],
    placement: slot === 0 ? 'inside-before' : 'inside-after',
    slot,
    top,
    height,
    boundary: Math.max(0, Math.min(Math.max(0, height - 2), boundaries[slot] - bodyBounds.top - top)),
  };
}

/** While the phone drawer frame's transform transition runs after the panel
 *  closed, marks it `data-closing` so its content slides out with the sheet.
 *  The mark clears when the transition ends or cancels, and on a reopen. */
function useDrawerClosingMark(panelRef: RefObject<HTMLElement | null>, open: boolean): void {
  useLayoutEffect(() => {
    const panel = panelRef.current;
    if (!panel) return undefined;
    if (open) {
      delete panel.dataset.closing;
      return undefined;
    }
    const frame = panel.closest('.sidebar-drawer-frame');
    if (!frame || drawerCommitIsInstant(frame)) return undefined;
    const sliding = frame
      .getAnimations()
      .some((a) => a instanceof CSSTransition && a.transitionProperty === 'transform' && a.playState === 'running');
    if (!sliding) return undefined;
    panel.dataset.closing = 'true';
    const settle = (event: Event) => {
      if (event.target !== frame || (event as TransitionEvent).propertyName !== 'transform') return;
      delete panel.dataset.closing;
    };
    frame.addEventListener('transitionend', settle);
    frame.addEventListener('transitioncancel', settle);
    return () => {
      frame.removeEventListener('transitionend', settle);
      frame.removeEventListener('transitioncancel', settle);
      delete panel.dataset.closing;
    };
  }, [panelRef, open]);
}

/** The sashes between the views combined under `splitKey`. A drag writes each view's size once per frame, over the share
 *  React holds on it, and only a release hands the sizes on and stores them. */
function useSplitResize({
  splitKey,
  open,
  sizes,
  bodyRef,
  onSizes,
}: {
  splitKey: string;
  open: boolean;
  sizes: readonly number[];
  bodyRef: RefObject<HTMLElement | null>;
  onSizes(sizes: number[]): void;
}) {
  const drag = useRef<{
    index: number;
    y: number;
    totalPx: number;
    from: readonly number[];
    sections: readonly HTMLElement[];
    sizes: number[] | null;
  } | null>(null);
  const frameKey = useRef({});
  const gesture = useResizeGesture((commit) => {
    cancelLayoutFrame(frameKey.current);
    const current = drag.current;
    drag.current = null;
    if (!current?.sizes) return;
    for (const section of current.sections) section.style.removeProperty('flex-basis');
    if (!commit) return;
    onSizes(current.sizes);
    try {
      window.localStorage.setItem(splitKey, JSON.stringify(current.sizes));
    } catch {
      /* split ratio remains active for this renderer */
    }
  });
  const { cancel } = gesture;
  // biome-ignore lint/correctness/useExhaustiveDependencies: the views a drag was sizing are no longer the ones shown
  useLayoutEffect(cancel, [cancel, splitKey, open]);
  return (index: number) => ({
    onPointerDown: (event: React.PointerEvent<HTMLDivElement>) => {
      const body = bodyRef.current;
      if (event.button !== 0 || !body) return;
      event.preventDefault();
      gesture.begin(event);
      drag.current = {
        index,
        y: event.clientY,
        totalPx: Math.max(1, body.clientHeight),
        from: sizes,
        sections: Array.from(body.querySelectorAll<HTMLElement>(':scope > .workbench-side-section')),
        sizes: null,
      };
    },
    onPointerMove: (event: React.PointerEvent<HTMLDivElement>) => {
      const current = drag.current;
      if (!current || !event.currentTarget.hasPointerCapture(event.pointerId)) return;
      const { from, index, y, totalPx } = current;
      const next = resizeSideSplitSizes(from, index, event.clientY - y, totalPx);
      if (next[index] === (current.sizes ?? from)[index]) return;
      current.sizes = next;
      scheduleLayoutFrame(frameKey.current, () => {
        // Its order is its place in the group, where a view of the group may not be drawn.
        for (const section of current.sections) section.style.flexBasis = `${next[Number(section.style.order) / 2]}%`;
      });
    },
    ...gesture.handlers,
  });
}

function useRetainedRoots(
  groups: readonly WorkbenchSideViewGroup[],
  activeRoot: WorkbenchSideViewId | null,
  embedded: boolean
): readonly WorkbenchSideViewId[] {
  const [retainedRoots, setRetainedRoots] = useState<readonly WorkbenchSideViewId[]>([]);
  useEffect(() => {
    setRetainedRoots((current) => keepSameRoots(current, nextRetainedWorkbenchSideRoots(groups, current, activeRoot)));
  }, [activeRoot, groups]);
  useEffect(() => {
    if (embedded) return undefined;
    const timer = window.setTimeout(() => {
      setRetainedRoots((current) =>
        keepSameRoots(
          current,
          groups.map((group) => group[0]).filter((rootId): rootId is WorkbenchSideViewId => Boolean(rootId))
        )
      );
    }, 400);
    return () => window.clearTimeout(timer);
  }, [embedded, groups]);
  return retainedRoots;
}

/** One arrow press on a resize edge, as the session sidebar's and the session panel's edges move. */
const WIDTH_STEP = 16;

/** The resize edge's keys: the arrow away from the panel's outer edge widens
 *  it, the other narrows it; Home and End go to the least and the most. */
function sidePanelWidthForKey(key: string, side: WorkbenchSide, width: number, min: number, max: number) {
  if (key === (side === 'left' ? 'ArrowRight' : 'ArrowLeft')) return width + WIDTH_STEP;
  if (key === (side === 'left' ? 'ArrowLeft' : 'ArrowRight')) return width - WIDTH_STEP;
  if (key === 'Home') return min;
  if (key === 'End') return max;
  return null;
}

export function useSidePanelWidth({
  side,
  widthStorageKey,
  widthRange,
  widthOverride,
  onWidthDrag,
  panelRef,
}: Pick<WorkbenchSidePanelProps, 'side' | 'widthStorageKey' | 'widthRange' | 'widthOverride' | 'onWidthDrag'> & {
  panelRef?: RefObject<HTMLElement | null>;
}) {
  const widthKey = widthStorageKey ?? SIDE_PANEL_WIDTH_KEY[side];
  const widthMin = widthRange?.min ?? SIDE_PANEL_MIN_WIDTH[side];
  const widthMax = widthRange?.max ?? SIDE_PANEL_MAX_WIDTH[side];
  const widthInitial = widthRange?.initial ?? SIDE_PANEL_DEFAULT_WIDTH[side];
  const [width, setWidth] = useState(() => {
    try {
      const stored = Number(window.localStorage.getItem(widthKey));
      return Number.isFinite(stored) && stored > 0 ? Math.max(widthMin, Math.min(widthMax, stored)) : widthInitial;
    } catch {
      return widthInitial;
    }
  });
  const effectiveWidth = widthOverride ?? width;
  const effectiveWidthRef = useRef(effectiveWidth);
  effectiveWidthRef.current = effectiveWidth;
  const resizeStart = useRef<{ x: number; width: number } | null>(null);
  const dragPending = useRef<number | null>(null);
  const lastPreviewed = useRef<number | null>(null);
  const frameScheduled = useRef(false);
  const previewFrameKey = useRef({});
  useEffect(() => () => cancelLayoutFrame(previewFrameKey.current), []);
  const applyPreview = (value: number) => {
    if (lastPreviewed.current === value) return;
    lastPreviewed.current = value;
    if (onWidthDrag) {
      onWidthDrag(value, 'preview');
      return;
    }
    if (panelRef?.current) {
      panelRef.current.style.setProperty('--workbench-side-panel-width', `${value}px`);
      return;
    }
    setWidth(value);
  };
  const commitWidth = (value: number) => {
    const next = Math.max(widthMin, Math.min(widthMax, value));
    if (onWidthDrag) {
      onWidthDrag(next, 'commit');
      return;
    }
    setWidth(next);
    try {
      window.localStorage.setItem(widthKey, String(next));
    } catch {
      // A width that cannot persist only resets on the next launch.
    }
  };
  const resizeGesture = useResizeGesture((commit) => {
    cancelLayoutFrame(previewFrameKey.current);
    frameScheduled.current = false;
    lastPreviewed.current = null;
    const start = resizeStart.current;
    if (!start) return;
    resizeStart.current = null;
    const pending = dragPending.current;
    dragPending.current = null;
    if (!onWidthDrag && panelRef?.current) {
      panelRef.current.style.setProperty('--workbench-side-panel-width', `${effectiveWidthRef.current}px`);
    }
    // Only a width the gesture changed is written: one that never left its
    // starting width, or came back to it, puts back what was there.
    if (pending === null) return;
    if (!commit || pending === start.width) {
      if (onWidthDrag) onWidthDrag(start.width, 'cancel');
      else setWidth(start.width);
      return;
    }
    commitWidth(pending);
  });
  const resizeHandleProps = {
    onPointerDown: (event: React.PointerEvent<HTMLDivElement>) => {
      if (event.button !== 0) return;
      cancelLayoutFrame(previewFrameKey.current);
      frameScheduled.current = false;
      lastPreviewed.current = null;
      resizeGesture.begin(event);
      resizeStart.current = { x: event.clientX, width: effectiveWidth };
      dragPending.current = null;
    },
    onPointerMove: (event: React.PointerEvent<HTMLDivElement>) => {
      const start = resizeStart.current;
      if (!start || !event.currentTarget.hasPointerCapture(event.pointerId)) return;
      const delta = side === 'left' ? event.clientX - start.x : start.x - event.clientX;
      const next = Math.max(widthMin, Math.min(widthMax, Math.round(start.width + delta)));
      // Movement that leaves the width where it started (straight along the edge) is no resize yet.
      if (dragPending.current === null && next === start.width) return;
      if (dragPending.current === next) return;
      dragPending.current = next;
      if (!frameScheduled.current) {
        frameScheduled.current = true;
        applyPreview(next);
        scheduleLayoutFrame(previewFrameKey.current, () => {
          frameScheduled.current = false;
          const latest = dragPending.current;
          if (latest !== null) applyPreview(latest);
        });
      }
    },
    ...resizeGesture.handlers,
  };
  return { effectiveWidth, widthMin, widthMax, resizeHandleProps, commitWidth };
}

export function WorkbenchSidePanel({
  side,
  open,
  motion = 'animated',
  exiting = false,
  embedded = false,
  widthStorageKey,
  widthRange,
  widthOverride,
  onWidthDrag,
  resizable = true,
  hideTabs = false,
  groups,
  activeRoot,
  surfaces,
  surfacesActive = false,
  descriptors,
  onSelect,
  onMoveGroup,
  onMoveView,
  renderView,
  hiddenKey = '',
  footer,
}: WorkbenchSidePanelProps) {
  const selectedGroup = groups.find((group) => activeRoot !== null && group.includes(activeRoot)) ?? groups[0] ?? [];
  const root = selectedGroup[0] ?? null;
  const movable = side === 'left';
  const retainedRoots = useRetainedRoots(groups, activeRoot, embedded);
  const retainedGroups = groups.filter((group) => group[0] !== root && retainedRoots.includes(group[0]));
  const splitKey = sideSplitKey(side, selectedGroup);
  const [splitSizesByKey, setSplitSizesByKey] = useState<Record<string, number[]>>({});
  const splitSizes = splitSizesByKey[splitKey] ?? readSideSplitSizes(splitKey, selectedGroup.length);
  const panelRef = useRef<HTMLElement | null>(null);
  const { effectiveWidth, widthMin, widthMax, resizeHandleProps, commitWidth } = useSidePanelWidth({
    side,
    widthStorageKey,
    widthRange,
    widthOverride,
    onWidthDrag,
    panelRef,
  });
  const panelBodyRef = useRef<HTMLDivElement | null>(null);
  const [paneDrop, setPaneDrop] = useState<PaneDrop | null>(null);
  const splitSashProps = useSplitResize({
    splitKey,
    open,
    sizes: splitSizes,
    bodyRef: panelBodyRef,
    onSizes: (sizes) => setSplitSizesByKey((current) => ({ ...current, [splitKey]: sizes })),
  });
  const drawerPhone = usePhoneSurfaceMarked() && !embedded;
  usePhoneDrawerReach(panelRef, open, drawerPhone, Boolean(root) && groups.length > 0);
  useDrawerClosingMark(panelRef, open);
  if (!root || groups.length === 0) return null;
  return (
    <aside
      ref={panelRef}
      className="workbench-side-panel"
      data-side={side}
      data-motion={motion}
      data-embedded={embedded ? 'true' : undefined}
      data-closing={exiting && !open ? 'true' : undefined}
      hidden={!open}
      aria-hidden={open ? undefined : true}
      inert={open || drawerPhone ? undefined : true}
      style={
        {
          '--workbench-side-panel-width': `${effectiveWidth}px`,
          '--workbench-side-panel-min-width': `${widthMin}px`,
          '--workbench-side-panel-max-width': `${widthMax}px`,
        } as React.CSSProperties
      }
    >
      {resizable && (
        // biome-ignore lint/a11y/useSemanticElements: a focusable, draggable resize handle, not a thematic break; <hr> brings its own border and margins.
        <div
          className="workbench-side-panel-resize"
          role="separator"
          tabIndex={0}
          aria-label={side === 'left' ? t('Resize session sidebar') : t('Resize utility panel')}
          aria-orientation="vertical"
          aria-valuemin={widthMin}
          aria-valuemax={widthMax}
          aria-valuenow={effectiveWidth}
          aria-valuetext={t('{{width}} pixels', { width: effectiveWidth })}
          onKeyDown={(event) => {
            const next = sidePanelWidthForKey(event.key, side, effectiveWidth, widthMin, widthMax);
            if (next === null) return;
            event.preventDefault();
            commitWidth(next);
          }}
          {...resizeHandleProps}
        />
      )}
      <div className="workbench-side-panel-content">
        {side === 'right' && !hideTabs && (
          <header className="workbench-side-panel-tabs">
            <WorkbenchSideIconBar
              side="right"
              groups={groups}
              activeRoot={root}
              descriptors={descriptors}
              orientation="horizontal"
              onSelect={onSelect}
              onMoveGroup={onMoveGroup}
              onMoveView={onMoveView}
            />
          </header>
        )}
        {/* Selected and retained groups share one keyed tree. Separate JSX
            branches remounted every destination on selection, discarding its
            warmed controls, local state and scroll position. */}
        {[selectedGroup, ...retainedGroups].map((group) => {
          const selected = group[0] === root;
          const groupSplitKey = sideSplitKey(side, group);
          const sizes = selected
            ? splitSizes
            : (splitSizesByKey[groupSplitKey] ?? readSideSplitSizes(groupSplitKey, group.length));
          return (
            <div
              key={group[0]}
              className="workbench-side-panel-body"
              ref={selected ? panelBodyRef : undefined}
              hidden={!selected}
              // Under a showing surface (terminal, browser) the view stays
              // mounted but skips layout and paint: a large diff laid out
              // behind the terminal cost ~160ms on every terminal open.
              style={selected && surfacesActive ? { visibility: 'hidden', contentVisibility: 'hidden' } : undefined}
              inert={!selected || surfacesActive ? true : undefined}
              aria-hidden={!selected || surfacesActive ? true : undefined}
              onDragOver={(event) => {
                if (!selected || !movable || !carriesSideDrag(event)) return;
                const payload = dragPayload(event);
                const body = panelBodyRef.current;
                const target = payload && body ? measurePaneDrop(body, selectedGroup, payload, event) : null;
                setPaneDrop(target);
                // Where a drop would change nothing the body refuses it: no line, the no-drop cursor.
                if (!target) {
                  event.dataTransfer.dropEffect = 'none';
                  return;
                }
                event.preventDefault();
                event.dataTransfer.dropEffect = 'move';
              }}
              onDragLeave={(event) => {
                if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
                  setPaneDrop(null);
                }
              }}
              onDrop={(event) => {
                if (!selected || !movable || !paneDrop) return;
                const payload = dragPayload(event);
                if (!payload) {
                  setPaneDrop(null);
                  return;
                }
                event.preventDefault();
                dropSidePayload(payload, side, paneDrop.targetRoot, paneDrop.placement, onMoveGroup, onMoveView);
                setPaneDrop(null);
              }}
            >
              {selected && paneDrop && (
                <div
                  className="workbench-side-pane-drop-overlay"
                  data-drop-slot={paneDrop.slot}
                  style={{ top: paneDrop.top, height: paneDrop.height }}
                >
                  <span style={{ top: paneDrop.boundary }} />
                </div>
              )}
              {group.map((id, index) => {
                const descriptor = descriptors.get(id);
                if (!descriptor) return null;
                return (
                  <Fragment key={id}>
                    <WorkbenchSideSection
                      id={id}
                      active={selected && (open || exiting)}
                      movable={movable}
                      sectioned={group.length > 1}
                      order={index * 2}
                      basis={sizes[index] ?? 100 / group.length}
                      hiddenKey={typeof hiddenKey === 'function' ? hiddenKey(id) : hiddenKey}
                    >
                      {(active, titleDragProps) => renderView(id, active, titleDragProps)}
                    </WorkbenchSideSection>
                    {index < group.length - 1 && (
                      // biome-ignore lint/a11y/useSemanticElements: a draggable resize handle, not a thematic break; <hr> brings its own border and margins.
                      <div
                        className="workbench-side-sash"
                        role="separator"
                        aria-orientation="horizontal"
                        aria-label={t('Resize combined views')}
                        style={{ order: index * 2 + 1 }}
                        {...(selected ? splitSashProps(index) : undefined)}
                      />
                    )}
                  </Fragment>
                );
              })}
            </div>
          );
        })}
        {footer}
        {surfaces && (
          <div className="workbench-side-panel-surfaces" data-active={surfacesActive ? 'true' : 'false'}>
            {surfaces}
          </div>
        )}
      </div>
    </aside>
  );
}
