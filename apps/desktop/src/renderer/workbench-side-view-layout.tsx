import { Fragment, memo, useEffect, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from 'react';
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
import { useSideViewColumn } from './side-view-drag';
import { KeptScroll, SideViewSash, useSideViewSplit } from './side-view-split';
import type { WorkbenchSide, WorkbenchSideViewGroup, WorkbenchSideViewId } from './workbench-side-view-model';
export {
  discardLayoutForPaneBoundRight,
  initialActiveWorkbenchSideViews,
  normalizeWorkbenchSideViewLayout,
  pinnedRailViews,
  useWorkbenchSideViewLayout,
} from './workbench-side-view-model';
export type { WorkbenchSide, WorkbenchSideViewGroup, WorkbenchSideViewId } from './workbench-side-view-model';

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

const NO_VIEWS: WorkbenchSideViewGroup = [];

type BarDrop = { root: WorkbenchSideViewId; placement: 'before' | 'after' };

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

/** The pane dock's icons. The set is the pane's own: none of them moves. */
export function WorkbenchSideIconBar({
  side,
  groups,
  activeRoot,
  descriptors,
  orientation,
  onSelect,
}: {
  side: WorkbenchSide;
  groups: readonly WorkbenchSideViewGroup[];
  activeRoot: WorkbenchSideViewId | null;
  descriptors: ReadonlyMap<WorkbenchSideViewId, WorkbenchSideViewDescriptor>;
  orientation: 'vertical' | 'horizontal';
  onSelect(id: WorkbenchSideViewId): void;
}) {
  const { isVisible } = useDockIconVisibility();
  const renderedGroups = groups.filter((group) => descriptors.has(group[0]) && isVisible(group[0]));
  return (
    // biome-ignore lint/a11y/useSemanticElements: the bar's styles are written for a <div>.
    <div
      className={`workbench-side-icon-bar is-${orientation}`}
      role="navigation"
      aria-label={side === 'left' ? t('Sidebar') : t('Utility panel tabs')}
    >
      {renderedGroups.map((group) => {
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
            onPointerEnter={descriptor.onPrefetch}
            onFocus={descriptor.onPrefetch}
            onPointerDown={(event) => {
              if (event.button === 0) descriptor.onPrefetch?.();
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
  /** It is of the destination shown. */
  shown: boolean;
  active: boolean;
  sectioned: boolean;
  /** Its share of the column, in percent. */
  size: number;
  /** See WorkbenchSidePanel's `hiddenKey`. */
  hiddenKey: string;
  children(active: boolean): ReactNode;
}

function sameHiddenSection(previous: WorkbenchSideSectionProps, next: WorkbenchSideSectionProps): boolean {
  return (
    !previous.active &&
    !next.active &&
    previous.id === next.id &&
    previous.shown === next.shown &&
    previous.sectioned === next.sectioned &&
    previous.size === next.size &&
    previous.hiddenKey === next.hiddenKey
  );
}

const WorkbenchSideSection = memo(function WorkbenchSideSection({
  id,
  shown,
  active,
  sectioned,
  size,
  children,
}: WorkbenchSideSectionProps) {
  return (
    <section
      className="workbench-side-section"
      hidden={!shown}
      inert={shown ? undefined : true}
      aria-hidden={shown ? undefined : true}
      style={{ flexBasis: `${size}%` }}
      data-side-part={id}
      data-sectioned={sectioned ? 'true' : 'false'}
    >
      <div className="workbench-side-section-body">{children(active)}</div>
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

/** `current` when `next` names the same views in the same order. */
function keepSameViews(
  current: readonly WorkbenchSideViewId[],
  next: WorkbenchSideViewId[]
): readonly WorkbenchSideViewId[] {
  return next.length === current.length && next.every((id, index) => id === current[index]) ? current : next;
}

/** The views kept mounted, those of `shown` and the ones before (`current`), in the order they stand in the page. A move
 *  there starts a view's scroll over, and a hidden one's cannot be read to put it back: only the shown ones move, to the
 *  end, and only when they are not in their order. */
export function retainedSideViews(
  groups: readonly WorkbenchSideViewGroup[],
  current: readonly WorkbenchSideViewId[],
  shown: WorkbenchSideViewGroup
): WorkbenchSideViewId[] {
  const present = new Set(groups.flat());
  const views = [...current.filter((id) => present.has(id)), ...shown.filter((id) => !current.includes(id))];
  const inOrder = views.filter((id) => shown.includes(id)).every((id, index) => id === shown[index]);
  return inOrder ? views : [...views.filter((id) => !shown.includes(id)), ...shown];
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
  /** Where the width is stored. Another key means another width: a drag of the former one ends without effect. */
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
  /** A double click on the resize edge: the width is the default again. */
  onWidthReset?(): void;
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
  renderView(id: WorkbenchSideViewId, active: boolean): ReactNode;
  /** Hidden views keep their last render until shown; a change of this key
   *  renders them once more. A function keys each view on its own. */
  hiddenKey?: string | ((id: WorkbenchSideViewId) => string);
  /** Pinned under the shown destination, the same for every view. */
  footer?: ReactNode;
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

function useRetainedViews(
  groups: readonly WorkbenchSideViewGroup[],
  shown: WorkbenchSideViewGroup,
  embedded: boolean
): readonly WorkbenchSideViewId[] {
  const [retained, setRetained] = useState<readonly WorkbenchSideViewId[]>([]);
  useEffect(() => {
    setRetained((current) => keepSameViews(current, retainedSideViews(groups, current, shown)));
  }, [groups, shown]);
  useEffect(() => {
    if (embedded) return undefined;
    const timer = window.setTimeout(() => {
      setRetained((current) =>
        keepSameViews(current, [...current, ...groups.flat().filter((id) => !current.includes(id))])
      );
    }, 400);
    return () => window.clearTimeout(timer);
  }, [embedded, groups]);
  return retainedSideViews(groups, retained, shown);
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
  const { cancel: cancelResize } = resizeGesture;
  const resizedKey = useRef(widthKey);
  useLayoutEffect(() => {
    if (resizedKey.current === widthKey) return;
    resizedKey.current = widthKey;
    cancelResize();
  }, [widthKey, cancelResize]);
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

/** The destination shown: its views under one another, and the sashes that change their heights. The other views mounted
 *  stand hidden in the same list, so that one keeps what it holds whichever views join, leave or pass it. */
function WorkbenchSideViews({
  side,
  group,
  mounted,
  open,
  exiting,
  covered,
  descriptors,
  renderView,
  hiddenKey,
}: Pick<WorkbenchSidePanelProps, 'side' | 'open' | 'descriptors' | 'renderView'> & {
  group: WorkbenchSideViewGroup;
  /** Every view mounted, in the order they stand in the page. */
  mounted: readonly WorkbenchSideViewId[];
  exiting: boolean;
  /** A surface shows over the panel's body. */
  covered: boolean;
  hiddenKey: NonNullable<WorkbenchSidePanelProps['hiddenKey']>;
}) {
  const body = useRef<HTMLDivElement | null>(null);
  const views = group.filter((id) => descriptors.has(id));
  const { sizes, sashProps } = useSideViewSplit(body, side, views, open);
  useSideViewColumn(body, { host: 'left', open: side === 'left' && open });
  return (
    <div
      ref={body}
      className="workbench-side-panel-body"
      // Under a showing surface (terminal, browser) the view stays
      // mounted but skips layout and paint: a large diff laid out
      // behind the terminal cost ~160ms on every terminal open.
      style={covered ? { visibility: 'hidden', contentVisibility: 'hidden' } : undefined}
      inert={covered ? true : undefined}
      aria-hidden={covered ? true : undefined}
    >
      <KeptScroll column={body} order={mounted}>
        {mounted.map((id) => {
          if (!descriptors.has(id)) return null;
          const index = views.indexOf(id);
          const shown = index >= 0;
          return (
            <Fragment key={id}>
              {index > 0 && <SideViewSash {...sashProps(index - 1)} />}
              <WorkbenchSideSection
                id={id}
                shown={shown}
                active={shown && (open || exiting)}
                sectioned={shown && views.length > 1}
                size={shown ? sizes[index] : 100}
                hiddenKey={typeof hiddenKey === 'function' ? hiddenKey(id) : hiddenKey}
              >
                {(active) => renderView(id, active)}
              </WorkbenchSideSection>
            </Fragment>
          );
        })}
      </KeptScroll>
    </div>
  );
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
  onWidthReset,
  resizable = true,
  hideTabs = false,
  groups,
  activeRoot,
  surfaces,
  surfacesActive = false,
  descriptors,
  onSelect,
  renderView,
  hiddenKey = '',
  footer,
}: WorkbenchSidePanelProps) {
  const selectedGroup =
    groups.find((group) => activeRoot !== null && group.includes(activeRoot)) ?? groups[0] ?? NO_VIEWS;
  const root = selectedGroup[0] ?? null;
  const mounted = useRetainedViews(groups, selectedGroup, embedded);
  const panelRef = useRef<HTMLElement | null>(null);
  const { effectiveWidth, widthMin, widthMax, resizeHandleProps, commitWidth } = useSidePanelWidth({
    side,
    widthStorageKey,
    widthRange,
    widthOverride,
    onWidthDrag,
    panelRef,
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
          onDoubleClick={onWidthReset}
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
            />
          </header>
        )}
        <WorkbenchSideViews
          side={side}
          group={selectedGroup}
          mounted={mounted}
          open={open}
          exiting={exiting}
          covered={surfacesActive}
          descriptors={descriptors}
          renderView={renderView}
          hiddenKey={hiddenKey}
        />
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
