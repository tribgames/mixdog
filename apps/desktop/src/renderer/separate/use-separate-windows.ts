import { useEffect, useRef } from 'react';

import {
  type SeparateEvent,
  type SeparateHandover,
  type SeparatePanelKind,
  type SeparatePart,
  type SeparatePlace,
  separateKey,
} from '../../shared/separate-window';
import type { DesktopSessionSummary } from '../../shared/contract';
import { isAgentChatSession } from '../agent-chat-mode';
import type { AppNavigationShell } from '../app-root/use-app-navigation-shell';
import type { AppWorkspaceShell } from '../app-root/use-app-workspace-shell';
import { releaseBorrowedBrowserTabsOf, showBorrowedBrowserTab } from '../browser-pane-borrowed-tab';
import type { WorkspaceSelection } from '../nav-types';
import { paneDropDirection, paneDropPosition } from '../pane-drop-zone';
import {
  closeTabInPaneLeaf,
  findPaneLeaf,
  paneActiveSelection,
  paneLeafContainingKey,
  paneLeaves,
} from '../pane-layout';
import {
  type PaneDropZone,
  openInLeafState,
  singleTabFrontConversation,
  splitLeafAtState,
} from '../pane-workspace-state';
import type { PaneWorkspaceState } from '../pane-workspace-storage';
import { paneDockOwnerOf } from '../pane-side-dock-model';
import { getSessionTabMode } from '../session-tab-mode';
import { getSessionTerminalTabs } from '../session-terminal-tabs';
import { setSessionPanelShown } from '../side-panel-preferences';
import { navigationKey } from '../text-format';
import { sideFileKey, sideFileTabDirtyKey } from '../side-file-tabs';
import { useStableEvent } from '../use-stable-event';
import { draftHoldsWork } from '../use-pane-workspace-restore';
import { suppressVisualizeReveal, visualizeStateFor } from '../visualize-store';
import type { WorkbenchSideViewId } from '../workbench-side-view-model';
import { type Landing, tabOf } from './aim';
import { dropOver, endCarryOf, holdOver, openPartWindow, partRead, setCarryWorkspace, takeLanding } from './carry';
import { type ConversationPanels, type PanelPart, panelsIn, readPanelsBeside } from './conversation-panels';
import { conversationTab, draftOf, holdsMessage } from './draft-part';
import {
  type OutPart,
  focusPanelWindow,
  outPart,
  opensHere,
  outParts,
  panelPart,
  panelsAlong,
  panelWindow,
  keepClosed,
  readPanelTabs,
  separateWindows,
  setOutPart,
  tabWindow,
} from './out-parts';
import { putTabAtNodeEdge, putTabHome, takeTabOut } from './pane-places';
import { endPart, onReopened, reopenTab, restorePart, takeClosedHandover } from './part-state';
import { canSeparate } from './surfaces';

readPanelTabs('terminal', (sessionId) => getSessionTerminalTabs(sessionId).tabs);
readPanelTabs('visualize', (sessionId) => visualizeStateFor(sessionId).tabs);

interface SeparateWindowsOptions {
  shell: AppWorkspaceShell;
  sessions: AppNavigationShell['sessions'];
  /** The selection follows what the focused pane shows. */
  activatePaneSurface(selection: WorkspaceSelection): void;
  selectSideView(id: WorkbenchSideViewId, leafId: string): void;
}

/** The conversation the only pane goes on with: the next one of the list, then those before it, from the nearest. */
export function nextConversation(
  sessions: readonly DesktopSessionSummary[],
  sessionId: string,
  taken: (selection: WorkspaceSelection) => boolean
): WorkspaceSelection {
  const from = sessions.findIndex(({ id }) => id === sessionId);
  const order = [...sessions.slice(from + 1), ...sessions.slice(0, from + 1).reverse()];
  const next = order.find(
    ({ id, archived, agentSession }) =>
      archived !== true &&
      agentSession !== true &&
      id !== sessionId &&
      !isAgentChatSession(id) &&
      !taken({ kind: 'session', id })
  );
  return next ? { kind: 'session', id: next.id } : { kind: 'new' };
}

const openPanel = (front: string | null): ConversationPanels['open'] =>
  front === 'terminal' ||
  front === 'browser' ||
  front === 'visualize' ||
  front === 'session-diff' ||
  front === 'file' ||
  front === 'files' ||
  front === 'diff'
    ? front
    : null;

const zoneOf = (place: SeparatePlace | null): PaneDropZone | null => {
  const zone = place?.zone;
  return zone === 'left' || zone === 'right' || zone === 'top' || zone === 'bottom' ? zone : null;
};

/** `prev` with the tab at `landing`, or at the named `place`, or where it stood. */
export function landTab(
  prev: PaneWorkspaceState,
  tab: WorkspaceSelection,
  entry: OutPart | undefined,
  place: SeparatePlace | null,
  landing: Landing | undefined
): PaneWorkspaceState {
  const single = getSessionTabMode() === 'single';
  const zone = zoneOf(place);
  if (landing?.to === 'edge') {
    const { path, zone: edge } = landing;
    const next = putTabAtNodeEdge(prev, tab, path, paneDropDirection(edge), paneDropPosition(edge));
    if (next !== prev) return next;
  } else if (place?.leafId && landing?.to !== 'home' && findPaneLeaf(prev.layout, place.leafId)) {
    if (zone) return splitLeafAtState(prev, place.leafId, zone, tab, '');
    const index = landing?.to === 'pane' && 'insertIndex' in landing.action ? landing.action.insertIndex : undefined;
    return openInLeafState(prev, place.leafId, tab, index, single, draftHoldsWork);
  }
  return putTabHome(prev, tab, entry?.home, {
    keepDraft: draftHoldsWork,
    replaceKeyIn: single ? (leaf) => singleTabFrontConversation(leaf, tab) : undefined,
  });
}

export interface SeparateWindowsSide {
  /** The panel of a session whose conversation stands in a window of its own, as the user asks for it there. */
  showPanelOfOut(kind: SeparatePanelKind, sessionId: string): void;
}

/** Keeps this window's panes, docks and side panel to what stands in it while parts of it stand in windows of their own. */
export function useSeparateWindows({
  shell,
  sessions,
  activatePaneSurface,
  selectSideView,
}: SeparateWindowsOptions): SeparateWindowsSide {
  const { paneWorkspace, sessionPaneSurfaces, sideDocks, editorState } = shell;
  const { paneSideDocks, sideViewPlaces, workbenchSideLayout } = sideDocks;
  setCarryWorkspace(separateWindows() ? paneWorkspace : null);
  const panelsBeside = useStableEvent((sessionId: string) => {
    const { leaves } = paneWorkspace.now();
    const holder = leaves.find((leaf) => leaf.tabs.some((tab) => tab.kind === 'session' && tab.id === sessionId));
    const entry = holder && sideDocks.displayedDockEntry(holder.id, sessionId).entry;
    return {
      open: entry?.open ? openPanel(entry.surface || entry.view) : null,
      dock: paneSideDocks.partOf(sessionId),
      parts: panelsAlong(sessionId),
    };
  });
  useEffect(() => {
    readPanelsBeside(panelsBeside);
    return () => readPanelsBeside(null);
  }, [panelsBeside]);

  /** The panes as a canceled carry finds them again. */
  const followPanes = () => {
    const { layout, focusedLeafId } = paneWorkspace.whole();
    const front = findPaneLeaf(layout, focusedLeafId);
    const selection = front && paneActiveSelection(front);
    if (selection) activatePaneSurface(selection);
  };

  const takeTab = (key: string, entry: OutPart, tab: WorkspaceSelection) => {
    const before = paneWorkspace.whole();
    const conversation = tab.kind === 'session' ? tab.id : '';
    const held =
      tab.kind === 'studio'
        ? paneLeaves(before.layout).flatMap(({ tabs }) => tabs.filter((other) => other.kind === 'studio'))
        : [tab];
    const own = held[0];
    const taken =
      own &&
      takeTabOut(before, navigationKey(own), {
        single: getSessionTabMode() === 'single',
        next: () => {
          const next = nextConversation(
            sessions,
            conversation,
            (other) => tabWindow(other) !== null || paneLeafContainingKey(before.layout, navigationKey(other)) !== null
          );
          if (next.kind === 'session') reopenTab(separateKey({ kind: 'conversation', sessionId: next.id }));
          return next;
        },
      });
    if (!taken) {
      setOutPart(key, { ...entry, tab, leaving: undefined });
      return;
    }
    // Every Studio tab shows the one Studio.
    const layout = held.slice(1).reduce((now, other) => {
      const leaf = paneLeafContainingKey(now, navigationKey(other));
      return (leaf && closeTabInPaneLeaf(now, leaf.id, navigationKey(other))) || now;
    }, taken.state.layout);
    const state = findPaneLeaf(layout, taken.state.focusedLeafId)
      ? { ...taken.state, layout }
      : { layout, focusedLeafId: paneLeaves(layout)[0].id };
    snapshots.set(key, { before, after: state });
    setOutPart(key, { ...entry, tab: taken.tab, home: taken.home, leaving: undefined });
    paneWorkspace.change(() => state);
    followPanes();
  };

  /** Which panels of a conversation that is out stand in this window. */
  const setGuest = (kind: SeparatePanelKind, sessionId: string, here: boolean) => {
    const key = separateKey({ kind: 'conversation', sessionId });
    const entry = outPart(key);
    if (!entry || Boolean(entry.guests?.includes(kind)) === here) return;
    const others = (entry.guests ?? []).filter((guest) => guest !== kind);
    setOutPart(key, { ...entry, guests: here ? [...others, kind] : others });
  };

  /** The conversation whose dock shows the panel: one on screen, else the panel's own. */
  const besideNow = (kind: SeparatePanelKind, sessionId: string): string | undefined => {
    const { sessionSideSurfaces, sessionPanelViews, sessionSurfaceSources } = sessionPaneSurfaces;
    const shows = (id: string) => {
      if (kind === 'visualize') return id === sessionId && sessionPanelViews.get(id) === 'visualize';
      const source = sessionSurfaceSources.get(id);
      return (source?.surface === kind ? source.sessionId : id) === sessionId && sessionSideSurfaces.get(id) === kind;
    };
    return (
      shownPanes().find(({ conversation }) => shows(conversation))?.conversation ??
      (shows(sessionId) ? sessionId : undefined)
    );
  };

  const takePanel = (key: string, entry: OutPart, kind: SeparatePanelKind, sessionId: string) => {
    setOutPart(key, { ...entry, leaving: undefined });
    setGuest(kind, sessionId, false);
    if (panelWindow(kind, sessionId) === null) return;
    const { sessionSideSurfaces, sessionPanelViews, setSessionSideSurface, setSessionPanelView } = sessionPaneSurfaces;
    const beside = besideNow(kind, sessionId);
    if (!beside) return;
    setOutPart(key, { ...entry, beside, leaving: undefined });
    if (sessionSideSurfaces.get(beside)) setSessionSideSurface(beside, null);
    if (sessionPanelViews.get(beside)) setSessionPanelView(beside, null, { fold: true });
    const leaf = shownPanes().find(({ conversation }) => conversation === beside);
    if (leaf) paneSideDocks.setOpen(leaf.leafId, false);
  };

  const opened = useStableEvent(async (key: string, part: SeparatePart) => {
    if (part.kind === 'settings') return;
    const entry: OutPart = { ...outPart(key), part, leaving: true };
    setOutPart(key, entry);
    const panels = panelsIn(await partRead(key));
    // It may be back by now, or have ended.
    if (outPart(key) !== entry) return;
    vacate(key, panels ? { ...entry, panels: panels.held.map((panel) => panel.part) } : entry);
    // The editors go with their files: their text is in the backups the other window opens.
    for (const file of panels?.dock?.files ?? [])
      editorState.handleFileDirty(sideFileTabDirtyKey(sideFileKey(file)), false);
  });
  const vacate = useStableEvent((key: string, entry: OutPart) => {
    const { part } = entry;
    if (part.kind === 'studio' && sideDocks.activeSideViews.left === 'studio') {
      studioList.current = true;
      showLeft(null);
    }
    const tab = tabOf(part, entry);
    if (tab) takeTab(key, entry, tab);
    else if ('sessionId' in part) takePanel(key, entry, part.kind as SeparatePanelKind, part.sessionId);
  });

  /** The sidebar showed the Studio's list as it left: it comes back with it. */
  const studioList = useRef(false);
  const showLeft = (left: 'studio' | null) => sideDocks.setActiveSideViews((current) => ({ ...current, left }));

  const shownPanes = () =>
    paneWorkspace.now().leaves.flatMap((leaf) => {
      const front = paneActiveSelection(leaf);
      return front?.kind === 'session' ? [{ leafId: leaf.id, conversation: front.id }] : [];
    });
  /** Where a panel stands while its own conversation is out. */
  const guestPane = (leafId?: string) => {
    const shown = shownPanes();
    const { focusedLeafId } = paneWorkspace.now();
    return (
      shown.find((pane) => pane.leafId === leafId) ??
      shown.find((pane) => pane.leafId === focusedLeafId) ??
      shown[0] ??
      null
    );
  };
  /** The pane that shows the panel's conversation, opened where it stood if need be; else, while that has a window of its
   *  own, the pane the panel stands in as a guest. */
  const paneFor = (sessionId: string, leafId: string | undefined): { leafId: string; conversation: string } | null => {
    const own = shownPanes().find(({ conversation }) => conversation === sessionId);
    if (own) return own;
    if (tabWindow({ kind: 'session', id: sessionId })) return guestPane(leafId);
    if (leafId) paneWorkspace.focusLeaf(leafId);
    paneWorkspace.openInFocused(
      { kind: 'session', id: sessionId },
      paneSingleReplaceKey({ kind: 'session', id: sessionId }),
      { front: true }
    );
    followPanes();
    return shownPanes().find(({ conversation }) => conversation === sessionId) ?? null;
  };
  const paneSingleReplaceKey = (selection: WorkspaceSelection): string => {
    if (getSessionTabMode() !== 'single') return '';
    const { layout, focusedLeafId } = paneWorkspace.whole();
    const leaf = findPaneLeaf(layout, focusedLeafId);
    return leaf && !paneLeafContainingKey(layout, navigationKey(selection))
      ? singleTabFrontConversation(leaf, selection)
      : '';
  };

  const showGuest = (
    kind: 'terminal' | 'browser',
    sessionId: string,
    pane: { leafId: string; conversation: string }
  ) => {
    setGuest(kind, sessionId, true);
    if (kind === 'terminal') {
      if (sideViewPlaces.showTerminalInSidePanel(pane.leafId, pane.conversation, sessionId)) return;
      sessionPaneSurfaces.showSessionSurface(pane.conversation, sessionId, 'terminal');
    } else {
      const ownerName = sessions.find(({ id }) => id === sessionId)?.title ?? '';
      showBorrowedBrowserTab(pane.conversation, { ownerSessionId: sessionId, ownerName, tabId: '' });
      sessionPaneSurfaces.setSessionSideSurface(pane.conversation, 'browser');
    }
    paneSideDocks.select(pane.leafId, kind);
  };
  const showPanelOfOut = useStableEvent((kind: SeparatePanelKind, sessionId: string) => {
    const part = { kind, sessionId };
    const closed = tabWindow({ kind: 'session', id: sessionId }) && takeClosedHandover(separateKey(part));
    if (closed) {
      join(separateKey(part), part, closed);
      return;
    }
    if (focusPanelWindow(kind, sessionId)) return;
    const pane = guestPane();
    if (pane?.conversation === sessionId) selectSideView(kind, pane.leafId);
    else if (pane && kind !== 'visualize') showGuest(kind, sessionId, pane);
    else if (canSeparate(kind)) openPartWindow(panelPart(kind, sessionId));
  });

  const showPanel = (
    kind: SeparatePanelKind,
    sessionId: string,
    place: SeparatePlace | null,
    landing: Landing | undefined
  ) => {
    const pane = paneFor(sessionId, place?.leafId);
    if (!pane) return;
    paneWorkspace.focusLeaf(pane.leafId);
    if (pane.conversation !== sessionId) {
      if (kind !== 'visualize') showGuest(kind, sessionId, pane);
      return;
    }
    if (kind === 'terminal' && landing?.to === 'rail') {
      landing.land();
      setSessionPanelShown(true);
      return;
    }
    if (kind === 'terminal' && place?.zone === 'dock' && workbenchSideLayout.sideOf('terminal') === 'panel') {
      sideViewPlaces.takeOut('terminal');
      sessionPaneSurfaces.setSessionSideSurface(sessionId, 'terminal');
      paneSideDocks.select(pane.leafId, 'terminal');
      return;
    }
    selectSideView(kind, pane.leafId);
  };

  const returned = useStableEvent(
    async (part: SeparatePart, handover: SeparateHandover, place: SeparatePlace | null, canceled: boolean) => {
      const key = separateKey(part);
      const landing = takeLanding(key);
      endCarryOf(key);
      if (part.kind === 'settings') return;
      if (landing?.to === 'shut') {
        await closed(key, part, handover);
        return;
      }
      if (part.kind !== 'studio' && part.kind !== 'conversation' && joins(part)) {
        join(key, part, handover);
        return;
      }
      await restorePart(part, handover, outPart(key)?.panels);
      bringBack(key, part, place, landing, canceled, canceled ? null : panelsIn(handover));
    }
  );
  /** Whether a panel whose conversation is out goes into the window of that, for want of a place here. */
  const joins = (part: Extract<SeparatePart, { sessionId: string }>): boolean =>
    tabWindow({ kind: 'session', id: part.sessionId }) !== null && (part.kind === 'visualize' || !guestPane());
  const join = (key: string, part: PanelPart, handover: SeparateHandover) => {
    joined(key, part);
    separateWindows()
      ?.open({ kind: 'conversation', sessionId: part.sessionId }, { joins: { part, handover } })
      .catch(() => keepClosed({ part, handover, along: [] }));
  };
  /** The panel stands in the window of its conversation from now on. */
  const joined = (key: string, part: SeparatePart) => {
    setOutPart(key, null);
    if (!('sessionId' in part) || part.kind === 'conversation') return;
    setGuest(part.kind, part.sessionId, false);
    const conversation = separateKey({ kind: 'conversation', sessionId: part.sessionId });
    const entry = outPart(conversation);
    if (entry) setOutPart(conversation, { ...entry, panels: [...(entry.panels ?? []), part] });
  };
  const bringBack = useStableEvent(
    (
      key: string,
      part: SeparatePart,
      place: SeparatePlace | null,
      landing: Landing | undefined,
      canceled: boolean,
      panels: ConversationPanels | null
    ) => {
      const entry = outPart(key);
      const snapshot = snapshots.get(key);
      snapshots.delete(key);
      setOutPart(key, null);
      const tab = tabOf(part, entry);
      if (tab) {
        // It was in no pane before it was held.
        if (canceled && !entry?.home) return;
        paneWorkspace.change((prev) =>
          canceled && snapshot?.after === prev ? snapshot.before : landTab(prev, tab, entry, place, landing)
        );
        followPanes();
        if (part.kind === 'conversation') panelsHome(part.sessionId, panels);
        else if (studioList.current) showLeft('studio');
        studioList.current &&= part.kind !== 'studio';
        return;
      }
      if (entry?.leaving || !('sessionId' in part) || part.kind === 'conversation') return;
      if (canceled && !entry?.beside) return;
      showPanel(part.kind, part.sessionId, place, landing);
    }
  );
  /** The panels that stood in for this conversation's beside another one stand beside it again. */
  const guestsHome = (sessionId: string): boolean => {
    let stood = false;
    for (const host of releaseBorrowedBrowserTabsOf(sessionId)) {
      if (sessionPaneSurfaces.sessionSideSurfaces.get(host) !== 'browser') continue;
      sessionPaneSurfaces.setSessionSideSurface(host, null);
      sessionPaneSurfaces.setSessionSideSurface(sessionId, 'browser');
      stood = true;
    }
    for (const [host, source] of sessionPaneSurfaces.sessionSurfaceSources) {
      if (source.sessionId !== sessionId || sessionPaneSurfaces.sessionSideSurfaces.get(host) !== source.surface)
        continue;
      sessionPaneSurfaces.setSessionSideSurface(host, null);
      sessionPaneSurfaces.setSessionSideSurface(sessionId, source.surface);
      stood = true;
    }
    return stood;
  };
  const panelsHome = (sessionId: string, panels: ConversationPanels | null) => {
    const stood = guestsHome(sessionId);
    if (panels) awaitHome(sessionId, (leafId) => showPanels(leafId, sessionId, panels, stood));
  };
  const reopened = useStableEvent((part: SeparatePart, handover: SeparateHandover) => {
    if (part.kind === 'conversation') panelsHome(part.sessionId, panelsIn(handover));
  });
  useEffect(() => {
    onReopened(reopened);
    return () => onReopened(null);
  }, [reopened]);
  /** What stood beside the conversation in its window stands beside it here. */
  const showPanels = (leafId: string, sessionId: string, panels: ConversationPanels, stood: boolean) => {
    paneSideDocks.setPart(leafId, sessionId, panels.dock);
    const { open } = panels;
    if (stood || draftOf(sessionId)) return;
    const uncover = () => {
      sessionPaneSurfaces.setSessionSideSurface(sessionId, null);
      sessionPaneSurfaces.setSessionPanelView(sessionId, null, { fold: true });
    };
    if (open === 'terminal' || open === 'browser' || open === 'visualize' || open === 'session-diff') {
      // One with its place in the side panel is covered by what the dock showed as the conversation left.
      if (workbenchSideLayout.sideOf(open) === 'panel') uncover();
      selectSideView(open, leafId);
      return;
    }
    if (open === null) {
      if (sideDocks.displayedDockEntry(leafId, sessionId).entry.open) sideDocks.closePaneRightRegion(leafId);
      return;
    }
    uncover();
  };

  const awaitedHome = useRef(new Map<string, ((leafId: string) => void)[]>());
  const awaitHome = (owner: string, then: (leafId: string) => void) =>
    awaitedHome.current.set(owner, [...(awaitedHome.current.get(owner) ?? []), then]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: read again whenever a pane shows something else
  useEffect(() => {
    const shown = paneWorkspace.now().leaves.flatMap((leaf) => {
      const owner = paneDockOwnerOf(paneActiveSelection(leaf));
      return owner ? [{ leafId: leaf.id, owner }] : [];
    });
    for (const { owner } of shown) reopenTab(separateKey({ kind: 'conversation', sessionId: owner }));
    if (!awaitedHome.current.size) return;
    for (const { leafId, owner } of shown) {
      if (tabWindow(conversationTab(owner))) continue;
      const waiting = awaitedHome.current.get(owner);
      awaitedHome.current.delete(owner);
      for (const then of waiting ?? []) then(leafId);
    }
  }, [paneWorkspace.leaves]);

  const heard = useStableEvent((event: SeparateEvent) => {
    if (event.type === 'opened') void opened(event.key, event.part);
    else if (event.type === 'putBack') void returned(event.part, event.handover, event.place, event.canceled === true);
    else if (event.type === 'became') became(event.key, event.part, event.to, event.handover);
    else if (event.type === 'moved') {
      endCarryOf(event.key);
      joined(event.key, event.part);
    } else if (event.type === 'closed') {
      endCarryOf(event.key);
      snapshots.delete(event.key);
      if (event.part.kind === 'conversation') awaitedHome.current.delete(event.part.sessionId);
      void closed(event.key, event.part, event.handover);
    } else if (event.type === 'held') holdOver(event.part, event.point, event.window);
    else if (event.type === 'dropped') dropOver(event.part, event.point, event.window);
  });
  /** The part was still on its way out of its pane as its window ended or went on with another. */
  const takeLeaving = (key: string) => {
    const entry = outPart(key);
    const tab = entry?.leaving ? (entry.tab ?? tabOf(entry.part)) : null;
    if (entry && tab) takeTab(key, entry, tab);
  };
  /** What the part had in its window waits here for its next opening. A draft without anything in it has none. */
  const keep = (part: SeparatePart, handover: SeparateHandover, along: readonly PanelPart[]) => {
    if (part.kind === 'conversation' && draftOf(part.sessionId) && !holdsMessage(handover)) return;
    keepClosed({ part, handover, along });
  };
  /** The window shows `to` in place of `part`, from the same home. */
  const became = (key: string, part: SeparatePart, to: SeparatePart, handover: SeparateHandover | undefined) => {
    endCarryOf(key);
    takeLeaving(key);
    snapshots.delete(key);
    if (part.kind === 'conversation') awaitedHome.current.delete(part.sessionId);
    const { home, panels = [], gone } = outPart(key) ?? {};
    const tab = tabOf(to);
    setOutPart(key, null);
    setOutPart(separateKey(to), { part: to, ...(tab ? { tab } : {}), ...(home ? { home } : {}) });
    if (handover && !gone) keep(part, handover, panels);
  };
  /** The part is closed as by its own X here. Tabs end as by theirs, and so does a whole terminal, whose shells would run
   *  on unseen; the rest folds and opens with what it had in its window. Without a handover the part is gone. */
  const closed = useStableEvent(async (key: string, part: SeparatePart, left: SeparateHandover | undefined) => {
    const entry = outPart(key);
    const handover = entry?.gone ? undefined : left;
    takeLeaving(key);
    if (part.kind === 'studio') studioList.current = false;
    const tabs = 'tabIds' in part && part.tabIds !== undefined;
    if (handover && !entry?.putAway && (tabs || part.kind === 'terminal')) {
      await endPart(part, handover);
      setOutPart(key, null);
      if (!tabs) keep(part, {}, []);
      return;
    }
    setOutPart(key, null);
    if (part.kind === 'settings') return;
    const along = entry?.panels ?? [];
    if (!handover) {
      await restorePart(part, await partRead(key), along);
      return;
    }
    keep(part, handover, along);
    if (part.kind === 'studio' || part.kind === 'conversation') return;
    const { kind, sessionId, tabIds } = part;
    if (!tabIds && !entry?.putAway) {
      if (kind === 'browser') sessionPaneSurfaces.browserAutoRevealSuppressed.current.add(sessionId);
      if (kind === 'visualize' && visualizeStateFor(sessionId).tabs.length) suppressVisualizeReveal(sessionId);
    }
    // Its other tabs stand open here.
    if (besideNow(kind, sessionId)) opensHere(kind, sessionId, 'kept');
  });

  const reconcile = useStableEvent((windows: ReadonlyMap<string, SeparatePart>, settled: ReadonlySet<string>) => {
    for (const { part } of outParts()) {
      const key = separateKey(part);
      if (!windows.has(key) && !settled.has(key)) void closed(key, part, {});
    }
    for (const [key, part] of windows) if (!outPart(key) && !settled.has(key)) void opened(key, part);
  });
  useEffect(() => {
    const api = separateWindows();
    if (!api) return undefined;
    let live = true;
    const settled = new Set<string>();
    const stop = api.on((event) => {
      if (event.type === 'opened' || event.type === 'closed' || event.type === 'moved' || event.type === 'putBack')
        settled.add(event.key);
      else if (event.type === 'became') settled.add(event.key).add(separateKey(event.to));
      heard(event);
    });
    void api.list().then(
      (windows) => {
        if (live) reconcile(new Map(windows.map(({ key, part }) => [key, part])), settled);
      },
      () => {}
    );
    return () => {
      live = false;
      stop();
    };
  }, [heard, reconcile]);
  return { showPanelOfOut };
}

const snapshots = new Map<string, { before: PaneWorkspaceState; after: PaneWorkspaceState }>();
