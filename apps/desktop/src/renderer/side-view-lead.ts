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
  wanted = { id, leafId };
  for (const listener of [...listeners]) listener();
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
