import { useCallback, useEffect, useMemo, useState } from 'react';
import type { SidebarPanelKey } from './app-shell-components';
import {
  attachableTo,
  attachSideView,
  DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT,
  defaultSlotIndex,
  detachSideView,
  keepsLeftGroup,
  livesOnTheLeft,
  normalizePanelViews,
  separateSideViews,
  SIDE_VIEW_PARTS,
  type SideViewHost,
} from './side-view-groups';
import type { UtilityDockTab } from './UtilityDock';

export type WorkbenchSide = 'left' | 'right';
/** Browser Use and Terminal are session-owned pane-dock child views. Their
 *  header icons select persistent surfaces stacked over the classic panel. */
export type WorkbenchSideViewId =
  | 'sessions'
  | 'studio'
  | SidebarPanelKey
  | UtilityDockTab
  | 'session-diff'
  | 'visualize'
  | 'browser'
  | 'terminal'
  /** Agent home threads only: the agent's schedules (RoutinesPane). */
  | 'routines'
  /** Group rooms only: members, limits, leave/delete (AgentRoomPanel). */
  | 'room'
  /** Server windows only: the server's ports and their forwards to this PC. */
  | 'ports'
  /** The usage list. Its own place is the rail's foot button, so the layout
   *  holds it only while it stands under another view or in the side panel. */
  | 'usage'
  /** The project's file tree; the layout holds it only in the side panel. */
  | 'files'
  /** A sub-agent's conversation opened beside its chat from the Agents
   *  window. Never stored in the layout nor toggled from the strip: the
   *  pane's right groups carry it (paneRightGroupsFor). */
  | 'agent-session';
export type WorkbenchSideViewGroup = readonly WorkbenchSideViewId[];
/** `right`: the pane dock's fixed views. `panel`: what stands under the session sections in the side panel, absent
 *  while nothing does; Terminal keeps its dock place in `right` meanwhile, for a pane whose panel cannot show. */
export type WorkbenchSideViewLayout = Readonly<Record<WorkbenchSide, readonly WorkbenchSideViewGroup[]>> & {
  readonly panel?: readonly WorkbenchSideViewId[];
};

const WORKBENCH_SIDE_LAYOUT_KEY = 'mixdog.desktop.workbench-side-view-layout.v1';
/** The rail order and the pane-scoped right side replace every earlier
 *  placement rule, so one shot drops the stored arrangement instead of
 *  patching it. */
const PANE_BOUND_RIGHT_MIGRATION_KEY = 'mixdog.desktop.workbench-side-view-layout.pane-bound-right.v1';
const ALL_VIEW_IDS: readonly WorkbenchSideViewId[] = [
  'sessions',
  'studio',
  'projects',
  'workflows',
  'extensions',
  'skills',
  'schedules',
  'webhooks',
  'ports',
  'routines',
  'room',
  'session-diff',
  'visualize',
  'browser',
  'terminal',
  'agents',
  'search',
  'source-control',
  'pull-requests',
  'usage',
  'files',
];

export function isViewId(value: unknown): value is WorkbenchSideViewId {
  return ALL_VIEW_IDS.includes(value as WorkbenchSideViewId);
}

export function normalizeWorkbenchSideViewLayout(
  value: unknown,
  available: readonly WorkbenchSideViewId[] = ALL_VIEW_IDS
): WorkbenchSideViewLayout {
  const record = value && typeof value === 'object' ? (value as Record<string, unknown>) : {};
  const allowed = new Set(available);
  const seen = new Set<WorkbenchSideViewId>();
  const paneBound = new Set(DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT.right.flat());
  const accepts = (id: unknown): id is WorkbenchSideViewId => isViewId(id) && allowed.has(id) && !seen.has(id);
  const normalizeSide = (side: WorkbenchSide): WorkbenchSideViewId[][] => {
    const groups: WorkbenchSideViewId[][] = [];
    const rawGroups = Array.isArray(record[side]) ? record[side] : [];
    for (const rawGroup of rawGroups) {
      if (!Array.isArray(rawGroup)) continue;
      const group: WorkbenchSideViewId[] = [];
      for (const id of rawGroup) {
        if (!accepts(id) || !(side === 'right' ? paneBound.has(id) : attachableTo(id, 'left'))) continue;
        seen.add(id);
        group.push(id);
      }
      if (side === 'right') {
        if (group.length) groups.push(group);
        continue;
      }
      if (!keepsLeftGroup(group)) {
        seen.delete('usage');
        continue;
      }
      groups.push(group.slice(0, SIDE_VIEW_PARTS));
      for (const id of group.slice(SIDE_VIEW_PARTS)) {
        if (id === 'usage') seen.delete(id);
        else groups.push([id]);
      }
    }
    return groups;
  };
  const left = normalizeSide('left');
  let panel = normalizePanelViews(record.panel, accepts);
  const leftHome = DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT.left.flat();
  // The left never becomes empty: it takes its views back from a panel that holds the last of them.
  if (left.length === 0 && !leftHome.some((id) => accepts(id) && !panel.includes(id)))
    panel = panel.filter((id) => !livesOnTheLeft(id));
  for (const id of panel) if (livesOnTheLeft(id)) seen.add(id);
  const right = normalizeSide('right');
  for (const side of ['left', 'right'] as const) {
    const defaultOrder: WorkbenchSideViewId[] = [];
    for (const group of DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT[side]) defaultOrder.push(...group);
    const target = side === 'left' ? left : right;
    for (const id of defaultOrder) {
      if (!allowed.has(id) || seen.has(id)) continue;
      target.splice(defaultSlotIndex(target, defaultOrder, id), 0, [id]);
      seen.add(id);
    }
  }
  return { left, right, ...(panel.length > 0 ? { panel } : {}) };
}

/** The pinned ids shown on the left, in pin order: the activity rail's buttons top to bottom. */
export function pinnedRailViews(pins: readonly string[], shown: readonly WorkbenchSideViewId[]): WorkbenchSideViewId[] {
  const present = new Set<string>(shown);
  return pins.filter((id): id is WorkbenchSideViewId => present.has(id));
}

/** First active view per side: the left's first pinned shown view (else its first view), the right's leading group; null for an empty side. */
export function initialActiveWorkbenchSideViews(
  layout: WorkbenchSideViewLayout,
  pins: readonly string[]
): Record<WorkbenchSide, WorkbenchSideViewId | null> {
  const left = layout.left.flat().filter((id) => id !== 'usage');
  return {
    left: pinnedRailViews(pins, left)[0] ?? left[0] ?? null,
    right: layout.right[0]?.[0] ?? null,
  };
}

/** Removes the stored layout once, returning null so the defaults apply; later calls return `value`. */
export function discardLayoutForPaneBoundRight(
  storage: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>,
  value: unknown
): unknown {
  if (storage.getItem(PANE_BOUND_RIGHT_MIGRATION_KEY) === '1') return value;
  storage.setItem(PANE_BOUND_RIGHT_MIGRATION_KEY, '1');
  storage.removeItem(WORKBENCH_SIDE_LAYOUT_KEY);
  return null;
}

function readLayout(): unknown {
  try {
    return discardLayoutForPaneBoundRight(
      window.localStorage,
      JSON.parse(window.localStorage.getItem(WORKBENCH_SIDE_LAYOUT_KEY) || 'null')
    );
  } catch {
    return null;
  }
}

function persistLayout(layout: WorkbenchSideViewLayout): void {
  try {
    window.localStorage.setItem(WORKBENCH_SIDE_LAYOUT_KEY, JSON.stringify(layout));
  } catch {
    // Layout remains active for this renderer session.
  }
}

/** The arrangement of this device: kept over a restart and shared by its windows. `single` (the phone) shows every view
 *  in its own place, whatever is stored. */
export function useWorkbenchSideViewLayout(available: readonly WorkbenchSideViewId[], single = false) {
  const availableKey = available.join('\0');
  // Every known view, also the ones this window does not offer: a window without Ports must not drop where they stand.
  const [stored, setStored] = useState<WorkbenchSideViewLayout>(() => normalizeWorkbenchSideViewLayout(readLayout()));
  useEffect(() => {
    const onStorage = (event: StorageEvent) => {
      if (event.key === WORKBENCH_SIDE_LAYOUT_KEY || event.key === null)
        setStored(normalizeWorkbenchSideViewLayout(readLayout()));
    };
    window.addEventListener('storage', onStorage);
    return () => window.removeEventListener('storage', onStorage);
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: availableKey is the content signature of available, so an equal list does not recompute the layout
  const arranged = useMemo(
    () => normalizeWorkbenchSideViewLayout(single ? separateSideViews(stored) : stored, available),
    [availableKey, single, stored]
  );
  const [atHome, showAtHome] = useState<WorkbenchSideViewId | null>(null);
  const layout = useMemo(
    () => (atHome && arranged.panel?.includes(atHome) ? detachSideView(arranged, atHome) : arranged),
    [arranged, atHome]
  );
  /** The change as it lands, or null when this window's own layout or the whole one refuses it. */
  const changed = useCallback(
    (update: LayoutUpdate) => {
      if (update(arranged) === arranged) return null;
      const next = update(stored);
      return next === stored ? null : next;
    },
    [arranged, stored]
  );
  const commit = useCallback(
    (update: LayoutUpdate) => {
      const next = changed(update);
      if (!next) return false;
      persistLayout(next);
      setStored(next);
      return true;
    },
    [changed]
  );
  const attach = useCallback(
    (...move: AttachMove) => !single && commit((current) => attachSideView(current, ...move)),
    [commit, single]
  );
  const canAttach = useCallback(
    (...move: AttachMove) => !single && changed((current) => attachSideView(current, ...move)) !== null,
    [changed, single]
  );
  const detach = useCallback((id: WorkbenchSideViewId) => commit((current) => detachSideView(current, id)), [commit]);
  const reset = useCallback(() => {
    const first = normalizeWorkbenchSideViewLayout(null);
    commit((current) => (JSON.stringify(current) === JSON.stringify(first) ? current : first));
  }, [commit]);
  const sideOf = useCallback(
    (id: WorkbenchSideViewId): WorkbenchSide | 'panel' => {
      if (arranged.panel?.includes(id)) return 'panel';
      return arranged.right.some((group) => group.includes(id)) ? 'right' : 'left';
    },
    [arranged]
  );
  const groupFor = useCallback(
    (id: WorkbenchSideViewId): WorkbenchSideViewGroup =>
      layout.left.find((group) => group.includes(id)) ?? layout.right.find((group) => group.includes(id)) ?? [id],
    [layout]
  );
  return {
    layout,
    attach,
    canAttach,
    detach,
    reset,
    sideOf,
    groupFor,
    /** The left view attached in the side panel that `layout` has in its own place instead, for a panel with no room. */
    atHome,
    showAtHome,
  };
}

type LayoutUpdate = (current: WorkbenchSideViewLayout) => WorkbenchSideViewLayout;
/** The view, its new side, the view it stands beside there (null: the side panel's end) and on which side of that. */
type AttachMove = [
  id: WorkbenchSideViewId,
  host: SideViewHost,
  target: WorkbenchSideViewId | null,
  placement: 'before' | 'after',
];
