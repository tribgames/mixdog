import { useEffect } from 'react';
import type { DesktopTerminalRunRequest } from '../../shared/terminal-command';
import { moveChildSurfacePeek, recordChildSurfacePeek } from '../child-surface-peeks';
import { prefetchTerminalPane } from '../lazy-widgets';
import type { usePaneWorkspace } from '../pane-workspace-state';
import { focusPanelWindow } from '../separate/out-parts';
import {
  browserSurfaceRevealPlan,
  surfaceOwnerChain,
  surfaceRevealTarget,
  surfaceSessionName,
  type SurfaceOwnerSources,
} from '../session-browser-policy';
import { activeSessionTerminalId } from '../session-terminal-tabs';
import { handleTerminalRunRequest, onTerminalRevealRequested } from '../terminal-command-request';
import type { useAppSideDocks } from '../use-app-side-docks';
import type { useSessionPaneSurfaces } from '../use-session-pane-surfaces';
import { useStableEvent } from '../use-stable-event';
import { onVisualizeEmptied, onVisualizeRevealRequested } from '../visualize-store';

interface SessionSurfaceRevealOptions {
  paneWorkspace: Pick<ReturnType<typeof usePaneWorkspace>, 'focusedLeafId'>;
  paneSideDocks: ReturnType<typeof useAppSideDocks>['paneSideDocks'];
  sessionPaneSurfaces: ReturnType<typeof useSessionPaneSurfaces>;
  sessionOwners: readonly { leafId: string; sessionId: string | null }[];
  ownerSources: () => SurfaceOwnerSources;
  /** Terminal attached in the side panel opens there while the pane's panel can show it. */
  showTerminalInSidePanel?: ReturnType<typeof useAppSideDocks>['sideViewPlaces']['showTerminalInSidePanel'];
}

/** User-initiated terminal reveals, silent agent terminal tab adoption, and
 *  visualize reveals. Agent terminal runs never open or park the dock. */
export function useSessionSurfaceReveals({
  paneWorkspace,
  paneSideDocks,
  sessionPaneSurfaces,
  sessionOwners,
  ownerSources,
  showTerminalInSidePanel,
}: SessionSurfaceRevealOptions) {
  /** User-initiated reveal: show `sessionId`'s terminal in the dock (or the side panel, attached there) of the
   *  pane currently showing its owner chain. Never parks a reveal for later. */
  const revealSessionTerminal = useStableEvent((sessionId: string) => {
    if (focusPanelWindow('terminal', sessionId)) return;
    void prefetchTerminalPane().catch(() => {});
    const chain = surfaceOwnerChain(sessionId, ownerSources());
    const target = surfaceRevealTarget(sessionOwners, chain, paneWorkspace.focusedLeafId);
    if (!target.leafId) return;
    moveChildSurfacePeek(sessionId, 'terminal', target.sessionId);
    if (showTerminalInSidePanel?.(target.leafId, target.sessionId, sessionId)) return;
    sessionPaneSurfaces.showSessionSurface(target.sessionId, sessionId, 'terminal');
    paneSideDocks.select(target.leafId, 'terminal');
  });
  useEffect(() => onTerminalRevealRequested(revealSessionTerminal), [revealSessionTerminal]);

  // Agent `terminal` runs: adopt tabs quietly and record a sub-agent's
  // "Terminal · View" peek line on its owner conversation without opening the
  // dock, changing the selected surface/tab, or parking a reveal.
  const observeTerminalRun = useStableEvent((request: DesktopTerminalRunRequest) => {
    handleTerminalRunRequest(request);
    if (!request.sessionId) return;
    const sources = ownerSources();
    const chain = surfaceOwnerChain(request.sessionId, sources);
    if (chain.length <= 1) return;
    const target = surfaceRevealTarget(sessionOwners, chain, paneWorkspace.focusedLeafId);
    const peekOwner = target.leafId ? target.sessionId : (chain.at(-1) ?? request.sessionId);
    if (peekOwner === request.sessionId) return;
    recordChildSurfacePeek(peekOwner, {
      childSessionId: request.sessionId,
      childName: surfaceSessionName(request.sessionId, sources),
      surface: 'terminal',
      title: '',
      tabId: request.terminalId || activeSessionTerminalId(request.sessionId),
      failed: '',
      at: Date.now(),
    });
  });
  useEffect(() => window.mixdogDesktop?.onTerminalRunRequested?.(observeTerminalRun), [observeTerminalRun]);

  const revealSessionVisualize = useStableEvent((sessionId: string) => {
    if (focusPanelWindow('visualize', sessionId)) return;
    sessionPaneSurfaces.setSessionPanelView(sessionId, 'visualize', { agent: true, front: true });
    const { leafId } = browserSurfaceRevealPlan(sessionOwners, sessionId, paneWorkspace.focusedLeafId);
    if (leafId) paneSideDocks.select(leafId, 'visualize');
    sessionPaneSurfaces.queueDockReveal(sessionId, leafId ? null : 'visualize');
  });
  useEffect(() => onVisualizeRevealRequested(revealSessionVisualize), [revealSessionVisualize]);
  // The session's last visualize tab closed: its visualize view goes, on
  // screen or not, so no empty frame comes back (a waiting reveal too).
  const clearEmptiedVisualize = useStableEvent((sessionId: string) => {
    if (sessionPaneSurfaces.pendingDockReveals.current.get(sessionId) === 'visualize') {
      sessionPaneSurfaces.queueDockReveal(sessionId, null);
    }
    if (sessionPaneSurfaces.sessionPanelViews.get(sessionId) !== 'visualize') return;
    sessionPaneSurfaces.setSessionPanelView(sessionId, null, { agent: true });
  });
  useEffect(() => onVisualizeEmptied(clearEmptiedVisualize), [clearEmptiedVisualize]);

  // A reveal left for a session no pane showed takes effect once one does,
  // in front of that session's own file tabs or diff.
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-runs on every render's owners and each queued reveal; the map is read at run time
  useEffect(() => {
    const pending = sessionPaneSurfaces.pendingDockReveals.current;
    for (const [sessionId, view] of [...pending]) {
      const { leafId } = browserSurfaceRevealPlan(sessionOwners, sessionId, paneWorkspace.focusedLeafId);
      if (!leafId) continue;
      pending.delete(sessionId);
      paneSideDocks.select(leafId, view);
    }
  }, [sessionOwners, paneWorkspace.focusedLeafId, sessionPaneSurfaces.dockRevealTick]);
  return { revealSessionTerminal, revealSessionVisualize };
}
