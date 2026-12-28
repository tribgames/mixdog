// The conversation area's places of the parts that stand in windows of their own: what a tab leaves behind as it goes, and
// how it comes back to it.
import type { WorkspaceSelection } from '../nav-types';
import {
  activateTabInPaneLeaf,
  closeTabInPaneLeaf,
  createPaneLeaf,
  distributePaneRatiosAlong,
  findPaneLeaf,
  insertPaneBesideNode,
  type KeepDraft,
  neighborPaneLeafId,
  openTabInPaneLeaf,
  type PaneDirection,
  type PaneLeaf,
  type PaneNode,
  paneLeafContainingKey,
  paneLeafParentDirection,
  paneLeaves,
  smallestPanePathContaining,
} from '../pane-layout';
import type { PaneWorkspaceState } from '../pane-workspace-storage';
import { navigationKey } from '../text-format';

/** Where a tab stood. JSON. */
export interface PaneHome {
  leafId: string;
  index: number;
  /** What the only pane shows in its place. */
  filler?: WorkspaceSelection;
  /** Its pane closed with it. */
  cell?: {
    beside: string[];
    direction: PaneDirection;
    position: 'before' | 'after';
    /** The panes as they were, and their shape once this one had closed. */
    layout: PaneNode;
    left: string;
  };
}

const shapeOf = (node: PaneNode): string =>
  node.type === 'leaf'
    ? node.id
    : `${node.direction}${node.ratio.toFixed(4)}(${shapeOf(node.first)},${shapeOf(node.second)})`;

function splitAround(
  node: PaneNode,
  leafId: string
): { beside: PaneNode; direction: PaneDirection; position: 'before' | 'after' } | null {
  if (node.type === 'leaf') return null;
  const { first, second, direction } = node;
  if (first.type === 'leaf' && first.id === leafId) return { beside: second, direction, position: 'before' };
  if (second.type === 'leaf' && second.id === leafId) return { beside: first, direction, position: 'after' };
  return splitAround(first, leafId) ?? splitAround(second, leafId);
}

const isConversation = (tab: WorkspaceSelection) => tab.kind === 'session' || tab.kind === 'new';

/** `prev` without the tab `key`: its pane closes with its last tab; the only pane, or one that names a single conversation,
 *  goes on with `next()`. Null when no pane has it. */
export function takeTabOut(
  prev: PaneWorkspaceState,
  key: string,
  { single, next }: { single: boolean; next(): WorkspaceSelection }
): { state: PaneWorkspaceState; home: PaneHome; tab: WorkspaceSelection } | null {
  const leaf = paneLeafContainingKey(prev.layout, key);
  if (!leaf) return null;
  const index = leaf.tabs.findIndex((tab) => navigationKey(tab) === key);
  const tab = leaf.tabs[index];
  const home: PaneHome = { leafId: leaf.id, index };
  const others = leaf.tabs.filter((_, at) => at !== index);
  const only = prev.layout.type === 'leaf';
  const lastConversation = single && tab.kind === 'session' && !others.some(isConversation);
  if (only && (!others.length || lastConversation)) {
    const filler = next();
    const layout = openTabInPaneLeaf(prev.layout, leaf.id, filler, key);
    return { state: { ...prev, layout }, home: { ...home, filler }, tab };
  }
  const closed = closeTabInPaneLeaf(prev.layout, leaf.id, key) as PaneNode;
  if (others.length) {
    // The conversation behind the one that went, not the file beside it.
    const behind = single && leaf.activeKey === key ? others.findLast(isConversation) : undefined;
    const layout = behind ? activateTabInPaneLeaf(closed, leaf.id, navigationKey(behind)) : closed;
    return { state: { ...prev, layout }, home, tab };
  }
  const around = splitAround(prev.layout, leaf.id);
  const direction = paneLeafParentDirection(prev.layout, leaf.id);
  const layout = direction ? distributePaneRatiosAlong(closed, direction) : closed;
  const beside = around ? paneLeaves(around.beside).map(({ id }) => id) : [];
  if (around) {
    const { direction: along, position } = around;
    home.cell = { beside, direction: along, position, layout: prev.layout, left: shapeOf(layout) };
  }
  const focusedLeafId =
    prev.focusedLeafId === leaf.id
      ? (neighborPaneLeafId(prev.layout, leaf.id) ?? paneLeaves(layout)[0].id)
      : prev.focusedLeafId;
  return { state: { layout, focusedLeafId }, home, tab };
}

/** `cell`'s panes with those of `now` in them. */
function regrown(node: PaneNode, now: PaneNode, own: PaneLeaf): PaneNode {
  if (node.type === 'leaf') return node.id === own.id ? own : (findPaneLeaf(now, node.id) ?? node);
  return { ...node, first: regrown(node.first, now, own), second: regrown(node.second, now, own) };
}

/** `prev` with `tab` where it stood, in front there, or in the focused pane when nothing of that place is left. With
 *  `behind`, a pane that shows something else by now goes on showing it. */
export function putTabHome(
  prev: PaneWorkspaceState,
  tab: WorkspaceSelection,
  home: PaneHome | undefined,
  {
    behind = false,
    keepDraft,
    replaceKeyIn,
  }: { behind?: boolean; keepDraft?: KeepDraft; replaceKeyIn?(leaf: PaneLeaf): string } = {}
): PaneWorkspaceState {
  const key = navigationKey(tab);
  const there = paneLeafContainingKey(prev.layout, key);
  if (there) return { layout: activateTabInPaneLeaf(prev.layout, there.id, key), focusedLeafId: there.id };
  const { layout } = prev;
  const own = home && findPaneLeaf(layout, home.leafId);
  if (!own && home?.cell) {
    const { cell } = home;
    const leaf = createPaneLeaf(tab, home.leafId);
    if (shapeOf(layout) === cell.left) return { layout: regrown(cell.layout, layout, leaf), focusedLeafId: leaf.id };
    const left = new Set(cell.beside.filter((id) => findPaneLeaf(layout, id)));
    const path = smallestPanePathContaining(layout, left);
    if (path !== null) {
      return {
        layout: insertPaneBesideNode(layout, path, leaf, cell.direction, cell.position),
        focusedLeafId: leaf.id,
      };
    }
  }
  const leaf = own ?? findPaneLeaf(layout, prev.focusedLeafId) ?? paneLeaves(layout)[0];
  const filler = own && home?.filler;
  const fills =
    filler &&
    !(filler.kind === 'new' && keepDraft?.(filler)) &&
    leaf.tabs.some((other) => navigationKey(other) === navigationKey(filler));
  const replaceKey = fills ? navigationKey(filler) : (replaceKeyIn?.(leaf) ?? '');
  const shown = leaf.activeKey;
  let next = openTabInPaneLeaf(layout, leaf.id, tab, replaceKey, { index: own ? home?.index : undefined, keepDraft });
  next = activateTabInPaneLeaf(next, leaf.id, behind && !(fills && shown === replaceKey) ? shown : key);
  return { layout: next, focusedLeafId: behind ? prev.focusedLeafId : leaf.id };
}

/** `prev` with `tab` in a pane of its own at the edge of the panes at `path`. */
export function putTabAtNodeEdge(
  prev: PaneWorkspaceState,
  tab: WorkspaceSelection,
  path: string,
  direction: PaneDirection,
  position: 'before' | 'after'
): PaneWorkspaceState {
  const leaf = createPaneLeaf(tab);
  const layout = insertPaneBesideNode(prev.layout, path, leaf, direction, position);
  return layout === prev.layout ? prev : { layout, focusedLeafId: leaf.id };
}

/** What is stored of `state`: with the tabs that stand elsewhere where they belong, the last to go the first to return. */
export function withTabsHome(
  state: PaneWorkspaceState,
  out: readonly { tab?: WorkspaceSelection; home?: PaneHome }[],
  keepDraft?: KeepDraft
): PaneWorkspaceState {
  // What a draft in a window of its own holds is told only there.
  const drafts = new Set(out.flatMap(({ tab }) => (tab?.kind === 'new' ? [navigationKey(tab)] : [])));
  const keeps: KeepDraft = (draft) => drafts.has(navigationKey(draft)) || keepDraft?.(draft) === true;
  const homed = out.reduceRight(
    (now, { tab, home }) => (tab && home ? putTabHome(now, tab, home, { behind: true, keepDraft: keeps }) : now),
    state
  );
  return findPaneLeaf(homed.layout, state.focusedLeafId) ? { ...homed, focusedLeafId: state.focusedLeafId } : homed;
}
