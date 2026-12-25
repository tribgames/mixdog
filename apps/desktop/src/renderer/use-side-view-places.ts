// Opens a side view on the side it stands on, and moves one between the sides.
import { useCallback, useEffect, useState, type SetStateAction } from 'react';
import { prefetchTerminalPane } from './lazy-widgets';
import { paneFilesShowing, type PaneSideDockFolder } from './pane-side-dock-model';
import type { usePaneSideDocks } from './pane-side-dock-state';
import { opensHere } from './separate/out-parts';
import { sessionRailRoom } from './session-rail-layout';
import { sessionSurfaceSessionFor } from './session-side-surface-policy';
import { setSessionPanelShown } from './side-panel-preferences';
import { isConversationView, leadingSideView, type SideViewHost, type SideViewSpot } from './side-view-groups';
import { handBackFocus, leadToMovedSideView, leadToSideView } from './side-view-lead';
import { requestTerminalFocus } from './terminal-command-request';
import type { useSessionPaneSurfaces } from './use-session-pane-surfaces';
import { useStableEvent } from './use-stable-event';
import type { useWorkbenchSideViewLayout, WorkbenchSide, WorkbenchSideViewId } from './workbench-side-view-model';

type ActiveSideViews = Record<WorkbenchSide, WorkbenchSideViewId | null>;
/** `owner`: the tab the folder was revealed for (paneDockOwnerOf). */
type RevealedFolder = PaneSideDockFolder & { owner: string };

interface SideViewPlacesOptions {
  workbench: ReturnType<typeof useWorkbenchSideViewLayout>;
  activeLeft: WorkbenchSideViewId | null;
  setActiveSideViews(action: SetStateAction<ActiveSideViews>): void;
  applySidebarOpen(open: boolean): void;
  leafIds: readonly string[];
  focusedLeafId: string;
  /** The session a pane shows ('' for a draft or a non-session tab). */
  sessionOfLeaf(leafId: string): string;
  /** Its session or its New Task draft ('' for another tab). */
  ownerOfLeaf(leafId: string): string;
  paneSideDocks: ReturnType<typeof usePaneSideDocks>;
  /** Folds the pane's dock with all that stands in it, so that nothing covers its side panel. */
  uncoverSidePanel(leafId: string): void;
  sessionSurfaces: Pick<
    ReturnType<typeof useSessionPaneSurfaces>,
    'sessionSurfaceSources' | 'setSessionTerminalSource' | 'clearTerminalSurfaces'
  >;
}

export function useSideViewPlaces({
  workbench,
  activeLeft,
  setActiveSideViews,
  applySidebarOpen,
  leafIds,
  focusedLeafId,
  sessionOfLeaf,
  ownerOfLeaf,
  paneSideDocks,
  uncoverSidePanel,
  sessionSurfaces,
}: SideViewPlacesOptions) {
  const { layout, sideOf, groupFor, attach, canAttach, detach, reset, atHome, showAtHome } = workbench;

  useEffect(() => {
    if (atHome && activeLeft !== atHome) showAtHome(null);
  }, [activeLeft, atHome, showAtHome]);

  /** Whether the panel of `leafId` can show its own `id` now. Where it cannot, the view opens in the pane's dock. */
  const conversationViewFits = (id: WorkbenchSideViewId, leafId: string) =>
    sideOf(id) === 'panel' &&
    sessionRailRoom(leafId) === 'free' &&
    Boolean(id === 'terminal' ? sessionOfLeaf(leafId) : ownerOfLeaf(leafId));

  const showTerminal = (leafId: string, hostSessionId: string, sourceSessionId: string) => {
    if (!conversationViewFits('terminal', leafId)) return false;
    void prefetchTerminalPane().catch(() => {});
    sessionSurfaces.setSessionTerminalSource(hostSessionId, sourceSessionId);
    setSessionPanelShown(true);
    return true;
  };
  /** The terminal of `sourceSessionId` in the panel of the pane showing `hostSessionId`. False: it opens in the dock. */
  const showTerminalInSidePanel = useStableEvent(showTerminal);

  /** Shows the attached view `id` in the side panel. False: that panel has no place for it now. */
  const showInSidePanel = useStableEvent((id: WorkbenchSideViewId, leafId: string = focusedLeafId): boolean => {
    if (id === 'terminal') {
      const sessionId = sessionOfLeaf(leafId);
      if (!showTerminal(leafId, sessionId, sessionId)) return false;
      requestTerminalFocus(sessionId);
      return true;
    }
    if (isConversationView(id)) {
      if (!conversationViewFits(id, leafId)) return false;
      setSessionPanelShown(true);
      leadToSideView(id, leafId);
      return true;
    }
    const room = sessionRailRoom(leafId);
    if (sideOf(id) !== 'panel' || room === 'none') return false;
    if (room === 'covered') uncoverSidePanel(leafId);
    showAtHome(null);
    setSessionPanelShown(true);
    leadToSideView(id);
    return true;
  });

  const openLeftView = (id: WorkbenchSideViewId) => {
    setActiveSideViews((current) => (current.left === id ? current : { ...current, left: id }));
    applySidebarOpen(true);
    if (groupFor(id).length > 1) leadToSideView(id);
  };

  /** Opens the side a window-wide view stands on, on it; never folds it. */
  const showSideView = useStableEvent((id: WorkbenchSideViewId) => {
    const side = sideOf(id);
    if (side === 'right') {
      paneSideDocks.open(focusedLeafId, id);
      return;
    }
    if (side === 'panel') {
      if (showInSidePanel(id)) return;
      showAtHome(id);
    }
    openLeftView(id);
  });

  const [folders, setFolders] = useState<Readonly<Record<string, RevealedFolder>>>({});
  /** A folder link: the attached Files tree reveals it, else the dock's does. */
  const openFolder = useStableEvent((leafId: string, project: string, rel: string) => {
    if (!showInSidePanel('files', leafId)) {
      paneSideDocks.openFolder(leafId, project, rel);
      return;
    }
    const folder = { project, rel, nonce: Date.now(), owner: ownerOfLeaf(leafId) };
    setFolders((current) => ({ ...current, [leafId]: folder }));
  });
  /** The folder the attached Files tree of `leafId` was last asked to reveal for `owner`. */
  const revealedFolder = useCallback(
    (leafId: string, owner: string): PaneSideDockFolder | null =>
      folders[leafId]?.owner === owner ? folders[leafId] : null,
    [folders]
  );

  const shownGroup = () => layout.left.find((group) => activeLeft !== null && group.includes(activeLeft));
  /** The end of the group the left shows, or of the side panel in front. */
  const endOf = (host: SideViewHost): SideViewSpot =>
    host === 'left'
      ? { host, leafId: '', target: shownGroup()?.at(-1) ?? null, placement: 'after' }
      : { host, leafId: focusedLeafId, target: null, placement: 'after' };
  const fits = (id: WorkbenchSideViewId, { host, leafId, target, placement }: SideViewSpot) =>
    (host === 'left' || sessionRailRoom(leafId) !== 'none') && canAttach(id, host, target, placement);
  const canPlace = useStableEvent(fits);
  const canMoveTo = useStableEvent((id: WorkbenchSideViewId, host: SideViewHost): boolean => fits(id, endOf(host)));
  /** The left keeps showing the group `id` leaves, or its first view when nothing is left of it. */
  const leaveLeft = (id: WorkbenchSideViewId) => {
    const rest = groupFor(id).filter((member) => member !== id);
    setActiveSideViews((current) =>
      current.left === id ? { ...current, left: leadingSideView(rest) ?? null } : current
    );
  };
  /** The docks give up what now stands in the side panel. */
  const leaveDocks = (id: WorkbenchSideViewId) => {
    if (id === 'terminal') sessionSurfaces.clearTerminalSurfaces();
    if (id !== 'files') return;
    for (const leafId of leafIds) {
      const showing = paneFilesShowing(paneSideDocks.entryFor(leafId));
      paneSideDocks.closeFolder(leafId);
      if (showing) uncoverSidePanel(leafId);
    }
  };
  const put = (id: WorkbenchSideViewId, { host, leafId, target, placement }: SideViewSpot) => {
    if (!attach(id, host, target, placement)) return;
    if (host === 'left') {
      setActiveSideViews((current) => ({ ...current, left: id }));
      applySidebarOpen(true);
      leadToMovedSideView(id);
      return;
    }
    leaveLeft(id);
    const sessionId = sessionOfLeaf(leafId);
    const terminalOf = sessionSurfaceSessionFor(sessionSurfaces.sessionSurfaceSources, sessionId, 'terminal');
    if (isConversationView(id)) leaveDocks(id);
    if (sessionRailRoom(leafId) === 'covered') uncoverSidePanel(leafId);
    setSessionPanelShown(true);
    if (id === 'terminal') {
      // The dock lets go of a child's terminal as it folds: the panel goes on with it.
      sessionSurfaces.setSessionTerminalSource(sessionId, terminalOf);
      opensHere('terminal', terminalOf);
      requestTerminalFocus(sessionId);
    } else leadToMovedSideView(id, isConversationView(id) ? leafId : '');
  };
  const place = useStableEvent(put);
  const moveTo = useStableEvent((id: WorkbenchSideViewId, host: SideViewHost) => put(id, endOf(host)));
  const [handBack, setHandBack] = useState<{ leafId: string; near?: readonly WorkbenchSideViewId[] } | null>(null);
  // After the commit that drew the new arrangement: the title that held the focus is gone by then.
  useEffect(() => {
    if (handBack) handBackFocus(handBack.leafId, handBack.near);
  }, [handBack]);
  const takeOut = useStableEvent((id: WorkbenchSideViewId) => {
    const beside = sideOf(id) === 'panel' ? (layout.panel ?? []) : groupFor(id);
    if (!detach(id)) return;
    leaveLeft(id);
    setHandBack({ leafId: focusedLeafId, near: beside.filter((member) => member !== id) });
  });
  const resetPlaces = useStableEvent(() => {
    reset();
    setHandBack({ leafId: focusedLeafId });
  });

  return {
    showInSidePanel,
    showTerminalInSidePanel,
    showSideView,
    openFolder,
    revealedFolder,
    canMoveTo,
    moveTo,
    canPlace,
    place,
    takeOut,
    resetPlaces,
  };
}
