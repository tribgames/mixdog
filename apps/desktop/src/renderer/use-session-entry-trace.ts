import { createContext, useContext, useLayoutEffect } from 'react';
import { beginSessionEntry, reportPaneEntry } from './session-read-diagnostics';
import { PaneHandOverContext } from './session-rail-layout';
import { useSurfaceActive } from './surface-activity';
import { useReaderPane } from './transcript-list-reader-place';

export const EntryOnScreenContext = createContext(true);

export function useEntryOnScreen(): boolean {
  const shown = useContext(EntryOnScreenContext);
  const handOver = useContext(PaneHandOverContext);
  return shown && handOver !== 'outgoing';
}

// A new portal mounts its conversation only after attaching its host. Registration can publish synchronously before then.
export function SessionEntryRegistration({
  sessionId,
  pane,
  visit,
}: {
  sessionId: string;
  pane: string;
  visit: number;
}) {
  useLayoutEffect(() => {
    if (window.mixdogDesktop?.rendererDiagnostic) return beginSessionEntry(sessionId, pane, visit);
  }, [sessionId, pane, visit]);
  return null;
}

export function useSessionEntryTrace(
  sessionId: string,
  visit: number,
  preparing: boolean,
  hasLane: boolean,
  ready: boolean,
  unavailable: boolean
): void {
  const pane = useReaderPane();
  const onScreen = useEntryOnScreen();
  const active = useSurfaceActive() && onScreen && Boolean(sessionId && window.mixdogDesktop?.rendererDiagnostic);
  useLayoutEffect(() => {
    if (active) return beginSessionEntry(sessionId, pane, visit);
  }, [active, sessionId, pane, visit]);
  useLayoutEffect(() => {
    if (!active) return;
    if (hasLane) reportPaneEntry(sessionId, pane, visit, 'entry-lane');
    if (unavailable) {
      reportPaneEntry(sessionId, pane, visit, 'entry-unavailable', { hasLane });
      return;
    }
    if (preparing) return;
    if (!ready) {
      reportPaneEntry(sessionId, pane, visit, 'entry-covered', { hasLane });
      return;
    }
    reportPaneEntry(sessionId, pane, visit, 'entry-ready');
    // The commit removes the cover. Observe a paint opportunity without holding the handover for it.
    let frame = window.requestAnimationFrame(() => {
      frame = window.requestAnimationFrame(() => reportPaneEntry(sessionId, pane, visit, 'entry-visible'));
    });
    return () => window.cancelAnimationFrame(frame);
  }, [active, sessionId, pane, visit, hasLane, preparing, ready, unavailable]);
}
