import { useCallback, useMemo } from 'react';

import type { WorkspaceSelection } from './nav-types';
import { paneDropDirection, paneDropPosition } from './pane-drop-zone';
import { createNewTaskPaneLeaf, type PaneWorkspaceState } from './pane-workspace-storage';
import { usePaneWorkspaceState } from './use-pane-workspace-restore';
import { navigationKey } from './text-format';
import { isAgentChatSession } from './agent-chat-mode';
import { isMobileRemoteSurface } from './mobile-surface';
import { composerScopeHasContent } from './composer-draft';
import { draftHasName } from './draft-pane-prefs-store';
import { getSessionTabMode } from './session-tab-mode';
import { paneDockOwnerOf } from './pane-side-dock-model';
import {
  activateTabInPaneLeaf,
  canSplitPaneSize,
  closePaneLeaf,
  closeTabInPaneLeaf,
  createPaneLeaf,
  distributePaneRatiosAlong,
  findPaneLeaf,
  mergePaneLeaf,
  movePaneLeaf,
  movePaneLeafToNodeEdge,
  movePaneLeafToRootEdge,
  movePaneTabToNodeEdge,
  movePaneTabToRootEdge,
  neighborPaneLeafId,
  openTabInPaneLeaf,
  paneActiveSelection,
  paneLeafParentDirection,
  paneLeafContainingKey,
  paneLeaves,
  pinTabInPaneLeaf,
  reorderTabInPaneLeaf,
  updateTabSelectionInPaneLeaf,
  setPaneSplitRatio,
  splitPaneLeaf,
  type PaneDirection,
  type PaneLeaf,
  type PaneNode,
} from './pane-layout';

function rebalancePaneAxes(layout: PaneNode, ...directions: ReadonlyArray<PaneDirection | null>): PaneNode {
  let next = layout;
  const seen = new Set<PaneDirection>();
  for (const direction of directions) {
    if (!direction || seen.has(direction)) continue;
    seen.add(direction);
    next = distributePaneRatiosAlong(next, direction);
  }
  return next;
}

/** `prev` with `layout`, or `prev` itself when the layout did not change. */
function withLayout(prev: PaneWorkspaceState, layout: PaneNode): PaneWorkspaceState {
  return layout === prev.layout ? prev : { ...prev, layout };
}

export { initialPaneWorkspaceState } from './pane-workspace-storage';

/** Drop zone of a drag-to-split gesture over one pane. */
export type PaneDropZone = 'left' | 'right' | 'top' | 'bottom';

function isSoleNewTaskPane(layout: PaneNode, leafId: string): boolean {
  return layout.type === 'leaf' && layout.id === leafId && layout.tabs.length === 1 && layout.tabs[0].kind === 'new';
}

// The workspace commands as pure state transitions; usePaneWorkspace applies
// each through setState.

type DraftSelection = Extract<WorkspaceSelection, { kind: 'new' }>;
type KeepDraft = (draft: DraftSelection) => boolean;

/** A draft someone typed into or named: single-tab mode keeps it open behind. */
function draftHoldsWork(draft: DraftSelection): boolean {
  const draftKey = draft.draftId || 'default';
  return composerScopeHasContent(`draft:${draftKey}`) || draftHasName(draftKey);
}

/** Single-tab mode: the conversation in front of `leaf` (its session, or a
 *  draft with nothing typed and no name) that a session or draft opened there
 *  takes the place of, so the pane keeps one conversation; with another kind of
 *  tab in front, the conversation behind it. '' when `leaf` already holds the
 *  view or has no such conversation (only a draft with work, which stays open
 *  behind). A replaced session keeps running. */
function singleTabFrontConversation(
  leaf: PaneLeaf,
  selection: WorkspaceSelection,
  draftHasContent: (draft: DraftSelection) => boolean = draftHoldsWork
): string {
  if (selection.kind !== 'session' && selection.kind !== 'new') return '';
  const key = navigationKey(selection);
  if (leaf.tabs.some((tab) => navigationKey(tab) === key)) return '';
  const replaceable = (tab: WorkspaceSelection | null | undefined): tab is WorkspaceSelection =>
    tab?.kind === 'session' || (tab?.kind === 'new' && !draftHasContent(tab));
  const active = paneActiveSelection(leaf);
  if (replaceable(active)) return navigationKey(active);
  // Something else is in front (Studio, a pull request): the conversation behind it is still the pane's one.
  const behind = leaf.tabs.findLast((tab) => replaceable(tab));
  return behind ? navigationKey(behind) : '';
}

/** Single-tab mode: the tab a conversation opened in the focused pane takes
 *  the place of; '' when the view is already open in some pane (it is shown
 *  there instead). */
export function singleTabReplaceKey(
  leaves: readonly PaneLeaf[],
  focusedLeafId: string,
  selection: WorkspaceSelection,
  draftHasContent: (draft: DraftSelection) => boolean = draftHoldsWork
): string {
  const key = navigationKey(selection);
  if (leaves.some((leaf) => leaf.tabs.some((tab) => navigationKey(tab) === key))) return '';
  const focused = leaves.find((leaf) => leaf.id === focusedLeafId);
  return focused ? singleTabFrontConversation(focused, selection, draftHasContent) : '';
}

/** The tab a conversation opened in the focused pane replaces under the
 *  session-tab setting ('' with multiple tabs, where `now` is not read). */
export function sessionOpenReplaceKey(
  now: () => { leaves: readonly PaneLeaf[]; focusedLeafId: string; keepDraft?: KeepDraft },
  selection: WorkspaceSelection
): string {
  if (getSessionTabMode() !== 'single') return '';
  const { leaves, focusedLeafId, keepDraft } = now();
  return singleTabReplaceKey(leaves, focusedLeafId, selection, keepDraft);
}

/** Single-tab mode's pane ✕: the pane leaves the split and every tab it held
 *  joins its neighbor behind the neighbor's own tab, so nothing it held (a
 *  running session, an unsaved file, a terminal) closes. Focus moves to the
 *  neighbor only when the closed pane had it. */
export function closePaneKeepingTabsState(prev: PaneWorkspaceState, leafId: string): PaneWorkspaceState {
  const neighborId = neighborPaneLeafId(prev.layout, leafId);
  const neighbor = neighborId ? findPaneLeaf(prev.layout, neighborId) : null;
  if (!neighbor) return prev;
  const merged = mergeGroupState(prev, leafId, neighbor.id);
  if (merged === prev) return prev;
  return {
    layout: activateTabInPaneLeaf(merged.layout, neighbor.id, neighbor.activeKey),
    focusedLeafId: prev.focusedLeafId === leafId ? neighbor.id : prev.focusedLeafId,
  };
}

export function openInFocusedState(
  prev: PaneWorkspaceState,
  selection: WorkspaceSelection,
  replaceKey: string,
  options: { preview?: boolean; front?: boolean; keepDraft?: KeepDraft }
): PaneWorkspaceState {
  if (!replaceKey) {
    const key = navigationKey(selection);
    const focused = findPaneLeaf(prev.layout, prev.focusedLeafId);
    if (!focused?.tabs.some((tab) => navigationKey(tab) === key)) {
      const owner = paneLeaves(prev.layout).find(
        (leaf) => leaf.id !== prev.focusedLeafId && leaf.tabs.some((tab) => navigationKey(tab) === key)
      );
      if (owner) {
        return {
          layout: openTabInPaneLeaf(prev.layout, owner.id, selection, '', options),
          focusedLeafId: owner.id,
        };
      }
    }
  }
  const slot =
    !replaceKey &&
    isMobileRemoteSurface() &&
    agentChatSlotKey(findPaneLeaf(prev.layout, prev.focusedLeafId), selection);
  let layout = openTabInPaneLeaf(prev.layout, prev.focusedLeafId, selection, slot || replaceKey, options);
  if (slot || options.front) layout = activateTabInPaneLeaf(layout, prev.focusedLeafId, navigationKey(selection));
  return withLayout(prev, layout);
}

/** The pane's other agent chat that `selection` (an agent chat) replaces. */
export function agentChatSlotKey(leaf: PaneLeaf | null, selection: WorkspaceSelection): string {
  if (!leaf || selection.kind !== 'session' || !isAgentChatSession(selection.id)) return '';
  const key = navigationKey(selection);
  if (leaf.tabs.some((tab) => navigationKey(tab) === key)) return '';
  const held = leaf.tabs.find((tab) => tab.kind === 'session' && isAgentChatSession(tab.id));
  return held ? navigationKey(held) : '';
}

function openInLeafState(
  prev: PaneWorkspaceState,
  leafId: string,
  selection: WorkspaceSelection,
  index?: number,
  single = false,
  keepDraft?: KeepDraft
): PaneWorkspaceState {
  const target = findPaneLeaf(prev.layout, leafId);
  if (!target) return prev;
  const replaceKey = single ? singleTabFrontConversation(target, selection, keepDraft) : '';
  const key = navigationKey(selection);
  const owner = paneLeafContainingKey(prev.layout, key);
  let layout: PaneNode = prev.layout;
  if (owner && owner.id !== leafId) {
    const collapseDirection = owner.tabs.length === 1 ? paneLeafParentDirection(layout, owner.id) : null;
    const removed = closeTabInPaneLeaf(layout, owner.id, key);
    if (!removed || !findPaneLeaf(removed, leafId)) return prev;
    layout = rebalancePaneAxes(removed, collapseDirection);
  }
  let next = openTabInPaneLeaf(layout, leafId, selection, replaceKey, { index, keepDraft });
  // A replaced tab that was behind another keeps its place; the opened conversation is still what the user asked to see.
  if (replaceKey) next = activateTabInPaneLeaf(next, leafId, key);
  if (next === prev.layout && prev.focusedLeafId === leafId) return prev;
  return { layout: next, focusedLeafId: leafId };
}

function closeTabState(prev: PaneWorkspaceState, leafId: string, key: string): PaneWorkspaceState {
  const target = findPaneLeaf(prev.layout, leafId);
  if (!target) return prev;
  if (isSoleNewTaskPane(prev.layout, leafId)) return prev;
  const collapsing = target.tabs.length === 1;
  const fallback = collapsing ? neighborPaneLeafId(prev.layout, leafId) : null;
  const collapseDirection = collapsing ? paneLeafParentDirection(prev.layout, leafId) : null;
  const collapsedLayout = closeTabInPaneLeaf(prev.layout, leafId, key);
  if (collapsedLayout === prev.layout) return prev;
  if (!collapsedLayout) {
    const leaf = createNewTaskPaneLeaf(target.id);
    return { layout: leaf, focusedLeafId: leaf.id };
  }
  const layout = rebalancePaneAxes(collapsedLayout, collapseDirection);
  let focusedLeafId = prev.focusedLeafId;
  if (collapsing && prev.focusedLeafId === leafId) {
    focusedLeafId = fallback && findPaneLeaf(layout, fallback) ? fallback : paneLeaves(layout)[0].id;
  }
  return { layout, focusedLeafId };
}

function closeTabByKeyState(prev: PaneWorkspaceState, key: string): PaneWorkspaceState {
  let layout: PaneNode | null = prev.layout;
  let focusedLeafId = prev.focusedLeafId;
  if (isSoleNewTaskPane(prev.layout, prev.focusedLeafId)) return prev;
  for (const leaf of paneLeaves(prev.layout)) {
    if (!layout) break;
    if (!findPaneLeaf(layout, leaf.id)) continue;
    if (!leaf.tabs.some((tab) => navigationKey(tab) === key)) continue;
    const collapsing = leaf.tabs.length === 1;
    const fallback = collapsing ? neighborPaneLeafId(layout, leaf.id) : null;
    const collapseDirection = collapsing ? paneLeafParentDirection(layout, leaf.id) : null;
    layout = closeTabInPaneLeaf(layout, leaf.id, key);
    if (layout) layout = rebalancePaneAxes(layout, collapseDirection);
    if (collapsing && focusedLeafId === leaf.id && layout) {
      focusedLeafId = fallback && findPaneLeaf(layout, fallback) ? fallback : paneLeaves(layout)[0].id;
    }
  }
  if (layout === prev.layout) return prev;
  if (!layout) {
    const leaf = createNewTaskPaneLeaf(prev.focusedLeafId);
    return { layout: leaf, focusedLeafId: leaf.id };
  }
  if (!findPaneLeaf(layout, focusedLeafId)) focusedLeafId = paneLeaves(layout)[0].id;
  return { layout, focusedLeafId };
}

function closeLeafState(prev: PaneWorkspaceState, leafId: string): PaneWorkspaceState {
  if (isSoleNewTaskPane(prev.layout, leafId)) return prev;
  const fallback = neighborPaneLeafId(prev.layout, leafId);
  const collapseDirection = paneLeafParentDirection(prev.layout, leafId);
  const collapsedLayout = closePaneLeaf(prev.layout, leafId);
  if (collapsedLayout === prev.layout) return prev;
  if (!collapsedLayout) {
    const leaf = createNewTaskPaneLeaf(leafId);
    return { layout: leaf, focusedLeafId: leaf.id };
  }
  const layout = rebalancePaneAxes(collapsedLayout, collapseDirection);
  const focusedLeafId = prev.focusedLeafId === leafId ? (fallback ?? paneLeaves(layout)[0].id) : prev.focusedLeafId;
  return { layout, focusedLeafId };
}

function splitLeafAtState(
  prev: PaneWorkspaceState,
  leafId: string,
  zone: PaneDropZone,
  selection: WorkspaceSelection,
  sourceLeafId: string
): PaneWorkspaceState {
  const target = findPaneLeaf(prev.layout, leafId);
  const key = navigationKey(selection);
  if (!target) return prev;
  const targetActive = paneActiveSelection(target);
  if (sourceLeafId !== leafId && targetActive && navigationKey(targetActive) === key) return prev;
  let layout: PaneNode = prev.layout;
  // The pane holding the view: the drag's source, else (a split opened with
  // no source, "open to the side") whichever pane already has it, exactly
  // as openInLeafState moves it: one pane per view.
  const named = sourceLeafId ? findPaneLeaf(layout, sourceLeafId) : null;
  const source = named?.tabs.some((tab) => navigationKey(tab) === key) ? named : paneLeafContainingKey(layout, key);
  const collapseDirection = source?.tabs.length === 1 ? paneLeafParentDirection(layout, source.id) : null;
  if (source) {
    if (source.id === leafId && source.tabs.length === 1) return prev;
    const removed = closeTabInPaneLeaf(layout, source.id, key);
    if (!removed || !findPaneLeaf(removed, leafId)) return prev;
    layout = removed;
  }
  const leaf = createPaneLeaf(selection);
  const direction = paneDropDirection(zone);
  const splitLayout = splitPaneLeaf(layout, leafId, direction, leaf, 0.5, paneDropPosition(zone));
  if (splitLayout === prev.layout) return prev;
  const next = rebalancePaneAxes(splitLayout, collapseDirection, direction);
  return {
    layout: next,
    focusedLeafId: findPaneLeaf(next, leaf.id) ? leaf.id : prev.focusedLeafId,
  };
}

function moveTabState(
  prev: PaneWorkspaceState,
  sourceLeafId: string,
  key: string,
  targetLeafId: string,
  index?: number,
  keepDraft?: KeepDraft
): PaneWorkspaceState {
  if (!sourceLeafId || sourceLeafId === targetLeafId) return prev;
  const source = findPaneLeaf(prev.layout, sourceLeafId);
  const selection = source?.tabs.find((tab) => navigationKey(tab) === key);
  if (!source || !selection || !findPaneLeaf(prev.layout, targetLeafId)) return prev;
  const collapseDirection = source.tabs.length === 1 ? paneLeafParentDirection(prev.layout, sourceLeafId) : null;
  const removed = closeTabInPaneLeaf(prev.layout, sourceLeafId, key);
  if (!removed || !findPaneLeaf(removed, targetLeafId)) return prev;
  return {
    layout: rebalancePaneAxes(
      openTabInPaneLeaf(removed, targetLeafId, selection, '', { index, keepDraft }),
      collapseDirection
    ),
    focusedLeafId: targetLeafId,
  };
}

function mergeGroupState(
  prev: PaneWorkspaceState,
  sourceLeafId: string,
  targetLeafId: string,
  index?: number
): PaneWorkspaceState {
  const collapseDirection = paneLeafParentDirection(prev.layout, sourceLeafId);
  const mergedLayout = mergePaneLeaf(prev.layout, sourceLeafId, targetLeafId, index);
  if (mergedLayout === prev.layout) return prev;
  const layout = rebalancePaneAxes(mergedLayout, collapseDirection);
  return {
    layout,
    focusedLeafId: findPaneLeaf(layout, targetLeafId) ? targetLeafId : paneLeaves(layout)[0].id,
  };
}

function moveGroupAtState(
  prev: PaneWorkspaceState,
  sourceLeafId: string,
  targetLeafId: string,
  zone: PaneDropZone
): PaneWorkspaceState {
  const direction = paneDropDirection(zone);
  const collapseDirection = paneLeafParentDirection(prev.layout, sourceLeafId);
  const movedLayout = movePaneLeaf(prev.layout, sourceLeafId, targetLeafId, direction, paneDropPosition(zone));
  if (movedLayout === prev.layout) return prev;
  const layout = rebalancePaneAxes(movedLayout, collapseDirection, direction);
  return {
    layout,
    focusedLeafId: findPaneLeaf(layout, sourceLeafId) ? sourceLeafId : prev.focusedLeafId,
  };
}

/** A whole group moved to a pane edge; `move` performs the layout move for the zone's side. */
function moveGroupToEdgeState(
  prev: PaneWorkspaceState,
  sourceLeafId: string,
  zone: PaneDropZone,
  move: (direction: PaneDirection, position: ReturnType<typeof paneDropPosition>) => PaneNode
): PaneWorkspaceState {
  const direction = paneDropDirection(zone);
  const collapseDirection = paneLeafParentDirection(prev.layout, sourceLeafId);
  const movedLayout = move(direction, paneDropPosition(zone));
  if (movedLayout === prev.layout) return prev;
  return { layout: rebalancePaneAxes(movedLayout, collapseDirection, direction), focusedLeafId: sourceLeafId };
}

/** One tab moved to a pane edge; its emptied source group collapses. */
function moveTabToEdgeState(
  prev: PaneWorkspaceState,
  sourceLeafId: string,
  key: string,
  zone: PaneDropZone,
  move: (direction: PaneDirection, position: ReturnType<typeof paneDropPosition>) => PaneNode
): PaneWorkspaceState {
  const direction = paneDropDirection(zone);
  const source = findPaneLeaf(prev.layout, sourceLeafId);
  const collapseDirection = source?.tabs.length === 1 ? paneLeafParentDirection(prev.layout, sourceLeafId) : null;
  const movedLayout = move(direction, paneDropPosition(zone));
  if (movedLayout === prev.layout) return prev;
  const layout = rebalancePaneAxes(movedLayout, collapseDirection, direction);
  return { layout, focusedLeafId: paneLeafContainingKey(layout, key)?.id ?? prev.focusedLeafId };
}
/** What the side docks, which follow the panes, answer them. */
export type PaneDockAnswers = {
  /** Whether a tab (`paneDockOwnerOf`) has unsaved side files. */
  holdsUnsaved?: (owner: string) => boolean;
  /** Runs `run`, whose commands to this workspace are `change`, once what it leaves without a place is saved or
   *  discarded. */
  changePanes?: (change: () => void, run: () => void) => void;
};

export function usePaneWorkspace(
  initialSelection: WorkspaceSelection | null = null,
  answers?: { current: PaneDockAnswers }
) {
  const { setState, state, current, after, restoredFromStorage } = usePaneWorkspaceState(initialSelection);

  /** A lone draft whose work only its tab leads back to stays open behind what opens. */
  const keepDraft = useCallback<KeepDraft>(
    (draft) =>
      Boolean(answers?.current.holdsUnsaved?.(paneDockOwnerOf(draft))) ||
      (getSessionTabMode() === 'single' && draftHoldsWork(draft)),
    [answers]
  );
  const changePanes = useCallback(
    (change: () => void, run = change) => (answers?.current.changePanes ?? ((_change, now) => now()))(change, run),
    [answers]
  );

  /** The groups and the focused one as they are now, for a handler that may
   *  run before the render of the command before it. */
  const now = useCallback(() => {
    const { layout, focusedLeafId } = current.current;
    const leaves = paneLeaves(layout);
    return { leaves, focusedLeafId: (findPaneLeaf(layout, focusedLeafId) ?? leaves[0])?.id ?? '', keepDraft };
  }, [current, keepDraft]);

  const focusLeaf = useCallback(
    (leafId: string) => {
      setState((prev) =>
        prev.focusedLeafId !== leafId && findPaneLeaf(prev.layout, leafId) ? { ...prev, focusedLeafId: leafId } : prev
      );
    },
    [setState]
  );

  const setRatio = useCallback(
    (path: string, ratio: number) => {
      setState((prev) => withLayout(prev, setPaneSplitRatio(prev.layout, path, ratio)));
    },
    [setState]
  );

  const openInFocused = useCallback(
    (selection: WorkspaceSelection, replaceKey = '', options: { preview?: boolean; front?: boolean } = {}) => {
      setState((prev) => openInFocusedState(prev, selection, replaceKey, { ...options, keepDraft }));
    },
    [setState, keepDraft]
  );

  /** Explicit pane drop: open a closed view in the target group, or MOVE its
   *  existing tab there so one live surface per session remains invariant.
   *  With a single tab it takes the place of the group's conversation. */
  const openInLeaf = useCallback(
    (leafId: string, selection: WorkspaceSelection, index?: number) => {
      const single = getSessionTabMode() === 'single';
      setState((prev) => openInLeafState(prev, leafId, selection, index, single, keepDraft));
    },
    [setState, keepDraft]
  );

  /** Addressed draft promotion: replace the exact tab in its owning group
   * without changing which group currently owns keyboard focus. */
  const promoteInLeaf = useCallback(
    (leafId: string, selection: WorkspaceSelection, replaceKey: string) => {
      setState((prev) => {
        const leaf = findPaneLeaf(prev.layout, leafId);
        if (!leaf?.tabs.some((tab) => navigationKey(tab) === replaceKey)) return prev;
        return withLayout(prev, openTabInPaneLeaf(prev.layout, leafId, selection, replaceKey));
      });
    },
    [setState]
  );

  /** Refresh an open tab's own state (a browser tab's last URL/title) without
   *  activating, moving or refocusing anything. */
  const updateSelection = useCallback(
    (leafId: string, selection: WorkspaceSelection) => {
      setState((prev) => withLayout(prev, updateTabSelectionInPaneLeaf(prev.layout, leafId, selection)));
    },
    [setState]
  );

  const pinTab = useCallback(
    (leafId: string, key: string) => {
      setState((prev) => withLayout(prev, pinTabInPaneLeaf(prev.layout, leafId, key)));
    },
    [setState]
  );

  const pinTabByKey = useCallback(
    (key: string) => {
      setState((prev) => {
        const owner = paneLeafContainingKey(prev.layout, key);
        if (!owner) return prev;
        return withLayout(prev, pinTabInPaneLeaf(prev.layout, owner.id, key));
      });
    },
    [setState]
  );

  /** Strip click: activate a tab inside its group and focus that pane. */
  const activateTab = useCallback(
    (leafId: string, key: string) => {
      setState((prev) => {
        const layout = activateTabInPaneLeaf(prev.layout, leafId, key);
        if (layout === prev.layout && prev.focusedLeafId === leafId) return prev;
        return {
          layout,
          focusedLeafId: findPaneLeaf(layout, leafId) ? leafId : prev.focusedLeafId,
        };
      });
    },
    [setState]
  );

  const reorderTab = useCallback(
    (leafId: string, sourceKey: string, target: string | number) => {
      setState((prev) => withLayout(prev, reorderTabInPaneLeaf(prev.layout, leafId, sourceKey, target)));
    },
    [setState]
  );

  /** Close one tab in one group; an emptied group collapses into its sibling
   *  and hands focus to its neighbor (same fallback rule as the old strip). */
  const closeTab = useCallback(
    (leafId: string, key: string) => {
      setState((prev) => closeTabState(prev, leafId, key));
    },
    [setState]
  );

  /** Close a tab wherever it is open (global close paths: Ctrl+W, registry
   *  close). Groups that empty out collapse as usual. */
  const closeTabByKey = useCallback(
    (key: string) => {
      setState((prev) => closeTabByKeyState(prev, key));
    },
    [setState]
  );

  /** Editor split: the focused pane keeps its cell, the new
   *  pane opens beside (row) or below (column) it and takes focus. */
  const splitFocused = useCallback(
    (
      direction: PaneDirection,
      selection: WorkspaceSelection = { kind: 'new' },
      availableSize?: { width: number; height: number }
    ) => {
      if (availableSize && !canSplitPaneSize(direction, availableSize.width, availableSize.height)) return;
      setState((prev) => {
        const leaf = createPaneLeaf(selection);
        const splitLayout = splitPaneLeaf(prev.layout, prev.focusedLeafId, direction, leaf);
        if (splitLayout === prev.layout) return prev;
        return { layout: rebalancePaneAxes(splitLayout, direction), focusedLeafId: leaf.id };
      });
    },
    [setState]
  );

  const closeLeaf = useCallback(
    (leafId: string) => {
      setState((prev) => closeLeafState(prev, leafId));
    },
    [setState]
  );

  const closePaneKeepingTabs = useCallback(
    (leafId: string) => {
      setState((prev) => closePaneKeepingTabsState(prev, leafId));
    },
    [setState]
  );

  const splitLeafAt = useCallback(
    (leafId: string, zone: PaneDropZone, selection: WorkspaceSelection, sourceLeafId = '') => {
      setState((prev) => splitLeafAtState(prev, leafId, zone, selection, sourceLeafId));
    },
    [setState]
  );

  /** Drag-to-merge (center/strip drop): move a tab into another
   *  group; the emptied source group collapses and the target takes focus.
   *  A strip drop passes the pointed insert index. */
  const moveTab = useCallback(
    (sourceLeafId: string, key: string, targetLeafId: string, index?: number) => {
      setState((prev) => moveTabState(prev, sourceLeafId, key, targetLeafId, index, keepDraft));
    },
    [setState, keepDraft]
  );

  const mergeGroup = useCallback(
    (sourceLeafId: string, targetLeafId: string, index?: number) => {
      setState((prev) => mergeGroupState(prev, sourceLeafId, targetLeafId, index));
    },
    [setState]
  );

  const moveGroupAt = useCallback(
    (sourceLeafId: string, targetLeafId: string, zone: PaneDropZone) => {
      setState((prev) => moveGroupAtState(prev, sourceLeafId, targetLeafId, zone));
    },
    [setState]
  );

  const moveGroupToRootEdge = useCallback(
    (sourceLeafId: string, zone: PaneDropZone) => {
      setState((prev) =>
        moveGroupToEdgeState(prev, sourceLeafId, zone, (direction, position) =>
          movePaneLeafToRootEdge(prev.layout, sourceLeafId, direction, position)
        )
      );
    },
    [setState]
  );

  const moveGroupToNodeEdge = useCallback(
    (sourceLeafId: string, targetPath: string, zone: PaneDropZone) => {
      setState((prev) =>
        moveGroupToEdgeState(prev, sourceLeafId, zone, (direction, position) =>
          movePaneLeafToNodeEdge(prev.layout, sourceLeafId, targetPath, direction, position)
        )
      );
    },
    [setState]
  );

  const moveTabToRootEdge = useCallback(
    (sourceLeafId: string, key: string, zone: PaneDropZone) => {
      setState((prev) =>
        moveTabToEdgeState(prev, sourceLeafId, key, zone, (direction, position) =>
          movePaneTabToRootEdge(prev.layout, sourceLeafId, key, direction, position)
        )
      );
    },
    [setState]
  );

  const moveTabToNodeEdge = useCallback(
    (sourceLeafId: string, key: string, targetPath: string, zone: PaneDropZone) => {
      setState((prev) =>
        moveTabToEdgeState(prev, sourceLeafId, key, zone, (direction, position) =>
          movePaneTabToNodeEdge(prev.layout, sourceLeafId, key, targetPath, direction, position)
        )
      );
    },
    [setState]
  );
  const leaves = useMemo(() => paneLeaves(state.layout), [state.layout]);
  const focusedLeaf: PaneLeaf | null = useMemo(
    () => findPaneLeaf(state.layout, state.focusedLeafId) ?? leaves[0] ?? null,
    [state.layout, state.focusedLeafId, leaves]
  );

  return useMemo(
    () => ({
      layout: state.layout,
      restoredFromStorage,
      leaves,
      focusedLeaf,
      focusedLeafId: focusedLeaf?.id ?? '',
      now,
      after,
      changePanes,
      focusLeaf,
      openInFocused,
      openInLeaf,
      promoteInLeaf,
      updateSelection,
      pinTab,
      pinTabByKey,
      activateTab,
      reorderTab,
      closeTab,
      closeTabByKey,
      splitFocused,
      splitLeafAt,
      moveTab,
      mergeGroup,
      moveGroupAt,
      moveGroupToRootEdge,
      moveGroupToNodeEdge,
      moveTabToRootEdge,
      moveTabToNodeEdge,
      closeLeaf,
      closePaneKeepingTabs,
      setRatio,
    }),
    [
      state.layout,
      restoredFromStorage,
      leaves,
      focusedLeaf,
      now,
      after,
      changePanes,
      focusLeaf,
      openInFocused,
      openInLeaf,
      promoteInLeaf,
      updateSelection,
      pinTab,
      pinTabByKey,
      activateTab,
      reorderTab,
      closeTab,
      closeTabByKey,
      splitFocused,
      splitLeafAt,
      moveTab,
      mergeGroup,
      moveGroupAt,
      moveGroupToRootEdge,
      moveGroupToNodeEdge,
      moveTabToRootEdge,
      moveTabToNodeEdge,
      closeLeaf,
      closePaneKeepingTabs,
      setRatio,
    ]
  );
}
