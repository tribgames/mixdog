// Which side views stand under one another, and where: the rules alone, no DOM and no storage.
import type { WorkbenchSideViewGroup, WorkbenchSideViewId, WorkbenchSideViewLayout } from './workbench-side-view-model';

/** Where views stand under one another: the left sidebar, or the side panel at the right of a conversation. */
export type SideViewHost = 'left' | 'panel';

/** Beside which view a moved one stands (null: the side panel's end), and in which pane's side panel ('' on the left). */
export interface SideViewSpot {
  host: SideViewHost;
  leafId: string;
  target: WorkbenchSideViewId | null;
  placement: 'before' | 'after';
}

/** The most parts one side shows. The side panel's session sections count as one. */
export const SIDE_VIEW_PARTS = 3;
/** The session sections among the side panel's parts. */
export const SESSION_PART = 'session';
const PANEL_VIEWS = SIDE_VIEW_PARTS - 1;

/** The left rail carries Project-wide destinations, including Source Control.
 *  The right side belongs to the PANE: session Diff and session-owned surfaces lead, while legacy
 *  Pull Requests remains available behind its feature flag. Usage lives at the rail's foot and Files in the
 *  pane's dock, so neither has a place here until the user attaches it. */
export const DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT: WorkbenchSideViewLayout = {
  left: [
    ['sessions'],
    ['agents'],
    ['schedules'],
    ['projects'],
    ['workflows'],
    ['extensions'],
    ['skills'],
    ['studio'],
    ['source-control'],
    ['search'],
    ['webhooks'],
    ['ports'],
  ],
  right: [['routines'], ['room'], ['session-diff'], ['visualize'], ['browser'], ['terminal'], ['pull-requests']],
};

const LEFT_ORDER: readonly WorkbenchSideViewId[] = DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT.left.flat();

export function livesOnTheLeft(id: WorkbenchSideViewId): boolean {
  return LEFT_ORDER.includes(id);
}

/** Terminal and Files belong to the conversation in front: they show in each pane's own panel, every other view once
 *  in the window. */
export function isConversationView(id: WorkbenchSideViewId): boolean {
  return id === 'terminal' || id === 'files';
}

export function attachableTo(id: WorkbenchSideViewId, host: SideViewHost): boolean {
  return id === 'usage' || livesOnTheLeft(id) || (host === 'panel' && isConversationView(id));
}

export function defaultSlotIndex(
  groups: readonly WorkbenchSideViewGroup[],
  defaultOrder: readonly WorkbenchSideViewId[],
  id: WorkbenchSideViewId
): number {
  const rank = defaultOrder.indexOf(id);
  const index = groups.findIndex((group) => group.some((member) => defaultOrder.indexOf(member) > rank));
  return index < 0 ? groups.length : index;
}

/** The view a left group is named by: its first one with a place of its own in the rail. */
export function leadingSideView(group: WorkbenchSideViewGroup): WorkbenchSideViewId | undefined {
  return group.find((id) => id !== 'usage');
}

/** Usage never keeps a left group alone: its own place is the rail's foot. */
export function keepsLeftGroup(group: WorkbenchSideViewGroup): boolean {
  return leadingSideView(group) !== undefined;
}

export function sideViewHost(layout: WorkbenchSideViewLayout, id: WorkbenchSideViewId): SideViewHost | null {
  if (layout.panel?.includes(id)) return 'panel';
  return layout.left.some((group) => group.includes(id)) ? 'left' : null;
}

/** Whether `id` was put under another view or into the side panel, so it can be taken out again. */
export function isSideViewAttached(layout: WorkbenchSideViewLayout, id: WorkbenchSideViewId): boolean {
  if (layout.panel?.includes(id)) return true;
  const group = layout.left.find((members) => members.includes(id));
  return group !== undefined && group.length > 1 && leadingSideView(group) !== id;
}

function without(layout: WorkbenchSideViewLayout, id: WorkbenchSideViewId) {
  return {
    left: layout.left.map((group) => (group.includes(id) ? group.filter((member) => member !== id) : group)),
    panel: (layout.panel ?? []).filter((member) => member !== id),
  };
}

/** `current` itself when nothing moved, so a refused or empty move is told by identity. */
function arranged(
  current: WorkbenchSideViewLayout,
  left: readonly WorkbenchSideViewGroup[],
  panel: readonly WorkbenchSideViewId[]
): WorkbenchSideViewLayout {
  const kept = left.filter(keepsLeftGroup);
  if (kept.length === 0) return current;
  const next = { left: kept, right: current.right, ...(panel.length > 0 ? { panel } : {}) };
  const signature = (layout: WorkbenchSideViewLayout) => JSON.stringify([layout.left, layout.panel ?? []]);
  return signature(next) === signature(current) ? current : next;
}

const inserted = <T>(list: readonly T[], index: number, item: T): T[] => [
  ...list.slice(0, index),
  item,
  ...list.slice(index),
];

/** `id` moved to stand beside `target` (null: the side panel's end). The same layout when that is not allowed or
 *  changes nothing: a side holds at most SIDE_VIEW_PARTS, and the left keeps a view of its own. */
export function attachSideView(
  layout: WorkbenchSideViewLayout,
  id: WorkbenchSideViewId,
  host: SideViewHost,
  target: WorkbenchSideViewId | null,
  placement: 'before' | 'after'
): WorkbenchSideViewLayout {
  if (id === target || !attachableTo(id, host)) return layout;
  const rest = without(layout, id);
  const after = placement === 'after' ? 1 : 0;
  if (host === 'panel') {
    const at = target === null ? rest.panel.length : rest.panel.indexOf(target) + after;
    if (rest.panel.length >= PANEL_VIEWS || (target !== null && !rest.panel.includes(target))) return layout;
    return arranged(layout, rest.left, inserted(rest.panel, at, id));
  }
  const index = rest.left.findIndex((group) => target !== null && group.includes(target));
  const group = rest.left[index];
  if (!group || target === null || group.length >= SIDE_VIEW_PARTS) return layout;
  const joined = inserted(group, group.indexOf(target) + after, id);
  return arranged(
    layout,
    rest.left.map((members, position) => (position === index ? joined : members)),
    rest.panel
  );
}

/** `id` taken out, back to where it lives by default: its own rail place, the rail's foot (Usage) or the pane's dock
 *  (Terminal, Files). */
export function detachSideView(layout: WorkbenchSideViewLayout, id: WorkbenchSideViewId): WorkbenchSideViewLayout {
  if (!isSideViewAttached(layout, id)) return layout;
  const rest = without(layout, id);
  const left = livesOnTheLeft(id)
    ? inserted<WorkbenchSideViewGroup>(rest.left, defaultSlotIndex(rest.left, LEFT_ORDER, id), [id])
    : rest.left;
  return arranged(layout, left, rest.panel);
}

/** The views More lists, in order: every left one, one attached in the side panel at its own place. Usage is no view of
 *  the left's own. */
export function railSideViews(layout: WorkbenchSideViewLayout): WorkbenchSideViewId[] {
  let groups: readonly WorkbenchSideViewGroup[] = layout.left;
  for (const id of layout.panel ?? [])
    if (livesOnTheLeft(id)) groups = inserted(groups, defaultSlotIndex(groups, LEFT_ORDER, id), [id]);
  return groups.flat().filter((id) => id !== 'usage');
}

/** What a stored layout says of the side panel: each view once, none the left holds, no more than fit. */
export function normalizePanelViews(
  value: unknown,
  accepts: (id: unknown) => id is WorkbenchSideViewId
): WorkbenchSideViewId[] {
  const views: WorkbenchSideViewId[] = [];
  for (const id of Array.isArray(value) ? value : []) {
    if (views.length < PANEL_VIEWS && accepts(id) && attachableTo(id, 'panel') && !views.includes(id)) views.push(id);
  }
  return views;
}

/** The arrangement with nothing under anything: every left view in its own place. */
export function separateSideViews(layout: WorkbenchSideViewLayout): WorkbenchSideViewLayout {
  return {
    left: layout.left.flatMap((group) => group.filter((id) => id !== 'usage').map((id) => [id])),
    right: layout.right,
  };
}
