// An icon pressed leads to its view where it stands: the title shows a short wash and, for the keyboard, takes the focus.
import { type RefObject, useEffect, useRef } from 'react';
import { focusModality } from './focus-modality';
import type { WorkbenchSideViewId } from './workbench-side-view-model';

/** `leafId`: the pane, for a view each pane has its own of (Terminal, Files). */
type Lead = { id: WorkbenchSideViewId; leafId: string };

let wanted: Lead | null = null;
const listeners = new Set<() => void>();
/** Every title's own answer to which view it names, while that shows. */
const titles = new Set<() => (Lead & { element: HTMLElement }) | null>();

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
 *  shows, without `near`), else the panel button of the pane `leafId`. */
export function handBackFocus(leafId: string, near?: readonly WorkbenchSideViewId[]): void {
  if (focusModality() !== 'keyboard' || document.activeElement !== document.body) return;
  const shown = [...titles]
    .flatMap((title) => title() ?? [])
    .filter((title) => !title.leafId || title.leafId === leafId);
  const next = near ? near.flatMap((id) => shown.filter((title) => title.id === id))[0] : shown[0];
  const button = () =>
    document.querySelector<HTMLElement>(`[data-pane-id="${leafId}"] .pane-dock-toggle[data-view="session-panel"]`);
  (next?.element ?? button())?.focus({ preventScroll: true });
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
  const named = useRef<() => (Lead & { element: HTMLElement }) | null>(() => null);
  named.current = () => (active && id && target.current ? { id, leafId, element: target.current } : null);
  useEffect(() => {
    const listener = () => answer.current();
    const title = () => named.current();
    listeners.add(listener);
    titles.add(title);
    return () => {
      listeners.delete(listener);
      titles.delete(title);
    };
  }, []);
  // Every commit: the one that shows the view answers a request made before it.
  useEffect(() => answer.current());
}
