import { type RefObject, useInsertionEffect, useLayoutEffect, useSyncExternalStore } from 'react';

/** `name` on the root while `on`, for a stylesheet that would otherwise test
 *  the whole document with :has(). Set before any layout effect of the commit
 *  can measure, as the :has() was. */
export function useRootFlag(name: string, on: boolean): void {
  useInsertionEffect(() => {
    if (!on) return undefined;
    document.documentElement.setAttribute(name, '');
    return () => document.documentElement.removeAttribute(name);
  }, [name, on]);
}

const EXPANDED_SURFACE =
  '.session-terminal-surface-container[data-parked="false"][data-expanded="true"], .session-browser-surface-container[data-parked="false"][data-expanded="true"]';

/** Mirrors on the root whether an expanded terminal or browser surface shows
 *  (pane-layout.css), so no rule there tests the whole document with :has(),
 *  which any inserted node anywhere invalidated. Called wherever a surface is
 *  placed, parked or removed. */
export function syncExpandedSurfaceFlag(): void {
  const root = document.documentElement;
  const before = root.hasAttribute(EXPANDED_FLAG);
  if (root.toggleAttribute(EXPANDED_FLAG, Boolean(document.querySelector(EXPANDED_SURFACE))) !== before) tellExpanded();
}

const EXPANDED_FLAG = 'data-surface-expanded';
/** Pane docks expanded over the whole main panel (pane-side-dock-hooks.ts). */
let expandedDocks = 0;
const expandedListeners = new Set<() => void>();
function tellExpanded(): void {
  for (const listener of [...expandedListeners]) listener();
}

/** Counts a pane dock while it is expanded over the main panel, and marks the split leaf that holds it. */
export function useExpandedDock(expanded: boolean, host: RefObject<HTMLElement | null>): void {
  useLayoutEffect(() => {
    if (!expanded) return undefined;
    const leaf = host.current?.closest('.pane-leaf');
    leaf?.setAttribute('data-dock-expanded', '');
    expandedDocks += 1;
    tellExpanded();
    return () => {
      leaf?.removeAttribute('data-dock-expanded');
      expandedDocks -= 1;
      tellExpanded();
    };
  }, [expanded, host]);
}

/** Whether a dock, terminal or browser is expanded over the main panel: every other pane's dock lies under it. */
export function useMainPanelCovered(): boolean {
  return useSyncExternalStore(
    (listener) => {
      expandedListeners.add(listener);
      return () => expandedListeners.delete(listener);
    },
    () => expandedDocks > 0 || document.documentElement.hasAttribute(EXPANDED_FLAG),
    () => false
  );
}
