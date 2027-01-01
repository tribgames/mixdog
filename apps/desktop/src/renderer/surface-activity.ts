import { createContext, useCallback, useContext, useLayoutEffect, useRef } from 'react';
import { PaneHandOverContext } from './session-rail-layout';

/** True outside a retained-surface owner: standalone mounts stay active. */
export const SurfaceActiveContext = createContext(true);

/** Whether the dock a panel stands in is open, from the press that closes it (a phone's sheet still slides away then);
 *  null outside a dock. */
export const DockOpenContext = createContext<boolean | null>(null);

export function useSurfaceActive(): boolean {
  return useContext(SurfaceActiveContext);
}

/** Moves when a hidden surface is to draw its stores as they are now once, though it stays hidden (hidden-conversation.tsx). */
export const SurfaceCatchUpContext = createContext(0);

/** `read` of a store, for a surface kept mounted behind another: hidden, it goes on answering what it answered last, so a
 *  change of the store draws nothing of it, and the commit that shows the surface again reads the store as it is then.
 *  `key` names what is read: another one is read at once, and so is one not `loaded` yet. */
export function useReadWhileShown<T>(read: () => T, key = '', loaded?: () => boolean): () => T {
  const active = useContext(SurfaceActiveContext);
  const catchUp = useContext(SurfaceCatchUpContext);
  const hold = active ? null : catchUp;
  const last = useRef<{ key: string; hold: number | null; value: T } | null>(null);
  return useCallback(() => {
    const held = last.current;
    if (hold !== null && held?.key === key && held.hold === hold) return held.value;
    const value = read();
    last.current = loaded?.() === false ? null : { key, hold, value };
    return value;
  }, [read, key, hold, loaded]);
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
