import { createContext, useContext, useLayoutEffect, useRef } from 'react';
import { PaneHandOverContext } from './session-rail-layout';

/** True outside a retained-surface owner: standalone mounts stay active. */
export const SurfaceActiveContext = createContext(true);

/** Whether the dock a panel stands in is open, from the press that closes it (a phone's sheet still slides away then);
 *  null outside a dock. */
export const DockOpenContext = createContext<boolean | null>(null);

export function useSurfaceActive(): boolean {
  return useContext(SurfaceActiveContext);
}

/** The surface is the one the user works in: on screen (not parked or retained) and not in a pane's handover (going
 *  out while the next one loads, or coming in unseen), exactly when its host is not inert. An outgoing surface stays
 *  active, painted and live, but takes no input. */
export function useSurfaceInteractive(): boolean {
  const active = useContext(SurfaceActiveContext);
  const handOver = useContext(PaneHandOverContext);
  return active && handOver === null;
}

/** Reset only navigation owned by a surface that was actually closed.
 * Hidden prewarming and unrelated pane updates must not overwrite deep links
 * or drafts. The caller keeps data, operations and editor content separate. */
export function useSurfaceNavigationReset(active: boolean, reset: () => void): void {
  const wasActive = useRef(active);
  const latest = useRef(reset);
  latest.current = reset;
  useLayoutEffect(() => {
    const closed = wasActive.current && !active;
    wasActive.current = active;
    if (closed) latest.current();
  }, [active]);
}
