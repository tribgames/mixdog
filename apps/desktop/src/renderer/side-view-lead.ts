// An icon pressed leads to its view where it stands: the title shows a short wash and, for the keyboard, takes the focus.
import { type RefObject, useEffect, useRef } from 'react';
import { focusModality } from './focus-modality';
import type { WorkbenchSideViewId } from './workbench-side-view-model';

/** `leafId`: the pane, for a view each pane has its own of (Terminal, Files). */
type Lead = { id: WorkbenchSideViewId; leafId: string };

let wanted: Lead | null = null;
const listeners = new Set<() => void>();

/** Leads to `id`: now, or once the view it opens is drawn. The latest request wins. */
export function leadToSideView(id: WorkbenchSideViewId, leafId = ''): void {
  leadToMovedSideView(id, leafId);
  for (const listener of [...listeners]) listener();
}

/** Leads to `id` once its move is drawn: the title it still has where it stood leaves the page with the focus. */
export function leadToMovedSideView(id: WorkbenchSideViewId, leafId = ''): void {
  wanted = { id, leafId };
}

/** The keyboard's focus left the page with a view's title: the first of the views `near` that shows takes it (any that
 *  shows, without `near`), else the panel button of the pane `leafId`, else that pane's own title. */
export function handBackFocus(leafId: string, near?: readonly WorkbenchSideViewId[]): void {
  if (focusModality() !== 'keyboard') return;
  const pane = `[data-pane-id="${leafId}"]`;
  const titles = near ? near.map((id) => `[data-side-view-title="${id}"]`) : ['[data-side-view-title]'];
  const places = [
    ...titles.map((title) => `${title} .side-view-name [role="button"]`),
    `${pane} .pane-dock-toggle[data-view="session-panel"]`,
    `${pane} :is(.workspace-tab-compact-current, .workspace-tab.active .workspace-tab-main)`,
  ];
  // One that does not show takes no focus.
  for (const element of places.flatMap((place) => [...document.querySelectorAll<HTMLElement>(place)]))
    if (document.activeElement === document.body) element.focus({ preventScroll: true });
}

/** Answers the requests for `id` while its title shows. */
export function useSideViewLead(
  id: WorkbenchSideViewId | null,
  leafId: string,
  active: boolean,
  target: RefObject<HTMLElement | null>
): void {
  const answer = useRef(() => {});
  answer.current = () => {
    const element = target.current;
    if (!active || !element || wanted?.id !== id || wanted?.leafId !== leafId) return;
    wanted = null;
    // A view that took the focus itself (Search's field) keeps it.
    if (focusModality() === 'keyboard' && !element.closest('.workbench-side-section')?.contains(document.activeElement))
      element.focus({ preventScroll: true });
    const row = element.closest<HTMLElement>('[data-side-view-title]');
    row?.animate?.([{ backgroundColor: 'var(--mx-hover)' }, { backgroundColor: 'transparent' }], {
      duration: 600,
      easing: 'ease-out',
    });
  };
  useEffect(() => {
    const listener = () => answer.current();
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  }, []);
  // Every commit: the one that shows the view answers a request made before it.
  useEffect(() => answer.current());
}
