// The window-wide views attached in the side panel (Usage, Search, Source Control…). Each is drawn once for the window
// in an element of its own, which moves to the panel of the pane in front, so a view keeps what it holds when the focus
// changes panes and is never mounted twice.
import { memo, type ReactNode, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import { createPortal } from 'react-dom';
import { SideViewScope } from './side-view-title';
import type { WorkbenchSideViewId } from './workbench-side-view-model';

type Place = { element: HTMLElement; active: boolean };

const places = new Map<WorkbenchSideViewId, Place>();
const views = new Map<WorkbenchSideViewId, HTMLElement>();
const listeners = new Set<() => void>();
let parking: HTMLElement | null = null;
let shownViews: readonly WorkbenchSideViewId[] = [];

function announce(): void {
  const shown = [...places].filter(([, place]) => place.active).map(([id]) => id);
  if (shown.join() !== shownViews.join()) shownViews = shown;
  for (const listener of [...listeners]) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Puts the view's element where it shows now, or away. A move between two places in the page keeps its scroll
 *  positions, frames and focus (`moveBefore`); a browser without that starts them over. */
function seat(id: WorkbenchSideViewId): void {
  const view = views.get(id);
  const target = places.get(id)?.element ?? parking;
  if (!view || !target || view.parentElement === target) return;
  const movable = target as HTMLElement & { moveBefore?(node: Node, child: Node | null): void };
  if (movable.moveBefore && view.isConnected && target.isConnected) movable.moveBefore(view, null);
  else target.appendChild(view);
}

/** Where the attached view `id` shows in the panel of the pane in front. `active`: the panel is on screen. */
export function SidePanelViewPlace({ id, active }: { id: WorkbenchSideViewId; active: boolean }) {
  const ref = useRef<HTMLDivElement | null>(null);
  const activeRef = useRef(active);
  activeRef.current = active;
  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return undefined;
    places.set(id, { element, active: activeRef.current });
    seat(id);
    announce();
    return () => {
      if (places.get(id)?.element !== element) return;
      places.delete(id);
      // Before React takes this place out of the page, and the view with it.
      seat(id);
      announce();
    };
  }, [id]);
  useLayoutEffect(() => {
    const place = places.get(id);
    if (!place || place.element !== ref.current || place.active === active) return;
    places.set(id, { ...place, active });
    announce();
  }, [id, active]);
  return <div ref={ref} className="side-panel-view-place" />;
}

/** The window-wide views the side panel shows now. */
export function useShownSidePanelViews(): readonly WorkbenchSideViewId[] {
  return useSyncExternalStore(subscribe, () => shownViews);
}

type RenderView = (id: WorkbenchSideViewId, active: boolean) => ReactNode;

/** Off screen a view keeps its last render, as the left sidebar's hidden ones do. */
const SidePanelViewBody = memo(
  function SidePanelViewBody({ id, active, render }: { id: WorkbenchSideViewId; active: boolean; render: RenderView }) {
    return <>{render(id, active)}</>;
  },
  (previous, next) => !previous.active && !next.active && previous.id === next.id
);

function SidePanelView({ id, render }: { id: WorkbenchSideViewId; render: RenderView }) {
  const [element] = useState(() => {
    const container = document.createElement('div');
    container.className = 'workbench-side-section-body side-panel-view';
    return container;
  });
  const active = useSyncExternalStore(subscribe, () => places.get(id)?.active === true);
  // Nothing is mounted before the view first shows.
  const shown = useRef(false);
  if (active) shown.current = true;
  useLayoutEffect(() => {
    views.set(id, element);
    seat(id);
    return () => {
      if (views.get(id) === element) views.delete(id);
      element.remove();
    };
  }, [id, element]);
  if (!shown.current) return null;
  return createPortal(
    <SideViewScope id={id} active={active}>
      <SidePanelViewBody id={id} active={active} render={render} />
    </SideViewScope>,
    element
  );
}

function setParking(element: HTMLDivElement | null): void {
  parking = element;
}

/** Draws the attached window-wide views. One per window, beside the panes. */
export function SidePanelViews({ ids, render }: { ids: readonly WorkbenchSideViewId[]; render: RenderView }) {
  return (
    <>
      <div ref={setParking} className="side-panel-view-parking" hidden />
      {ids.map((id) => (
        <SidePanelView key={id} id={id} render={render} />
      ))}
    </>
  );
}
