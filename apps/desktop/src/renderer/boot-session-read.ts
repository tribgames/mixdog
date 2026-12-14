import { DESKTOP_SIDEBAR_DEFAULT_WIDTH, DESKTOP_SIDEBAR_MIN_WIDTH } from '../shared/window-layout';
import { markBootStage } from './boot-metrics';
import { isMobileDeviceSurface, isMobileRemoteSurface } from './mobile-surface';
import {
  clampPaneRatioForSizes,
  paneActiveSelection,
  paneActiveSessionIds,
  paneLeaves,
  paneNodeMinimumSize,
  type PaneNode,
} from './pane-layout';
import { safeLocalStorage } from './local-storage';
import {
  normalizePaneSideDocks,
  PANE_SIDE_DOCK_KEY,
  readStoredWidth,
} from './pane-side-dock-model';
import { paneLayoutFileStorage, readStoredPaneLayout } from './pane-workspace-storage';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { readRoutinesTilePreference, withRoutinesPanelDefault } from './routines-tile';
import { SESSION_RAIL_MIN_WIDTH, sessionRailFit } from './session-rail-layout';
import { requestSessionRead } from './session-read-request';
import {
  restoredSessionSurfaces,
  SESSION_DOCK_SURFACES_KEY,
  type SessionSideSurface,
  sessionSideDockEntryForSession,
} from './session-side-surface-policy';
import {
  getSessionPanelShown,
  getSidePanelMode,
  getSidePanelPosition,
  readSidebarOpen,
  resolveSidePanelPlacement,
  sidePanelLayout,
} from './side-panel-preferences';
import { normalizeWorkbenchSideViewLayout } from './workbench-side-view-model';

const ACTIVITY_RAIL_WIDTH = 48;
const PANE_SPLIT_HANDLE_WIDTH = 4;
const NARROW_SHELL_MAX_WIDTH = 760;
const SIDEBAR_WIDTH_KEY = 'mixdog:session-sidebar-width';
const SIDEBAR_MAX_WIDTH = 420;

function readStoredPaneDocks(storage: Storage | null): Record<string, unknown> {
  try {
    const raw = storage?.getItem(PANE_SIDE_DOCK_KEY);
    const parsed: unknown = raw ? JSON.parse(raw) : null;
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>;
    }
  } catch {
    // ignore malformed storage
  }
  return {};
}

function readStoredSessionSurfaces(storage: Storage | null): Map<string, SessionSideSurface> {
  try {
    const raw = storage?.getItem(SESSION_DOCK_SURFACES_KEY);
    if (!raw) return new Map();
    return restoredSessionSurfaces(JSON.parse(raw)).surfaces;
  } catch {
    return new Map();
  }
}

const DEFAULT_RIGHT_VIEW_GROUPS = normalizeWorkbenchSideViewLayout(null).right;

function dockCoversLeafInStore(
  storedDocks: Record<string, unknown>,
  storedSurfaces: ReadonlyMap<string, SessionSideSurface>,
  leafId: string,
  sessionId: string,
  bottom: boolean,
  defaultDockOpen: boolean
): boolean {
  if (bottom) return false;
  const entry = normalizePaneSideDocks(storedDocks, [leafId], DEFAULT_RIGHT_VIEW_GROUPS, defaultDockOpen)[leafId];
  if (!entry) return defaultDockOpen;
  const rememberedSurface = storedSurfaces.get(sessionId) ?? null;
  const panel = withRoutinesPanelDefault(new Map(), readRoutinesTilePreference(), new Set()).get(sessionId);
  return sessionSideDockEntryForSession(entry, sessionId, rememberedSurface, null, panel).open;
}

export type SessionDockOpen = (leafId: string, sessionId: string) => boolean;

/** Whether opening `sessionId` inside `leafId` will restore an open right-side dock covering the session rail. */
export function storedRightDockCoversSession(leafId: string, sessionId: string, dockOpen?: SessionDockOpen): boolean {
  if (!leafId || !sessionId) return false;
  const windowWidth = typeof window !== 'undefined' && Number.isFinite(window.innerWidth) ? window.innerWidth : 0;
  const windowHeight = typeof window !== 'undefined' && Number.isFinite(window.innerHeight) ? window.innerHeight : 0;
  const bottom =
    windowWidth > 0 && resolveSidePanelPlacement(getSidePanelPosition(), windowWidth, windowHeight) === 'bottom';
  if (bottom) return false;
  if (dockOpen) return dockOpen(leafId, sessionId);
  const narrowShell = windowWidth > 0 && windowWidth <= NARROW_SHELL_MAX_WIDTH;
  const modeLayout = sidePanelLayout(narrowShell ? 'close-both' : getSidePanelMode());
  const storage = safeLocalStorage();
  return dockCoversLeafInStore(
    readStoredPaneDocks(storage),
    readStoredSessionSurfaces(storage),
    leafId,
    sessionId,
    false,
    modeLayout.dockOpen
  );
}

/** The sessions the stored pane layout will paint (focused pane first), read
 *  exactly as `usePaneWorkspace` restores them. Whether they still exist is
 *  that hook's catalog authorization; here a stale id only fails its read. */
export function restoredSessionIds(): string[] {
  const stored = readStoredPaneLayout(safeLocalStorage()) ?? readStoredPaneLayout(paneLayoutFileStorage());
  return stored ? paneActiveSessionIds(paneLeaves(stored.layout), stored.focusedLeafId) : [];
}

/** Restored session ids whose pane's session panel will be uncovered on first paint
 *  (matching `paneDockRailLayout` / `PaneSideDock`: rail fits beside the conversation
 *  and no right-side dock covers it). */
export function restoredUncoveredRailSessionIds(): string[] {
  if (!getSessionPanelShown() || isMobileDeviceSurface() || isMobileRemoteSurface()) return [];
  const windowWidth = typeof window !== 'undefined' && Number.isFinite(window.innerWidth) ? window.innerWidth : 0;
  const windowHeight = typeof window !== 'undefined' && Number.isFinite(window.innerHeight) ? window.innerHeight : 0;
  if (windowWidth <= 0) return [];
  const storage = safeLocalStorage();
  const stored = readStoredPaneLayout(storage) ?? readStoredPaneLayout(paneLayoutFileStorage());
  if (!stored) return [];

  const narrowShell = windowWidth <= NARROW_SHELL_MAX_WIDTH;
  const mode = narrowShell ? 'close-both' : getSidePanelMode();
  const modeLayout = sidePanelLayout(mode);
  const sidebarOpen = !narrowShell && (modeLayout.sidebarLockedOpen || readSidebarOpen());
  const sidebarWidth = sidebarOpen
    ? readStoredWidth(SIDEBAR_WIDTH_KEY, DESKTOP_SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH, DESKTOP_SIDEBAR_DEFAULT_WIDTH)
    : 0;
  const workspaceWidth = Math.max(0, windowWidth - (narrowShell ? 0 : ACTIVITY_RAIL_WIDTH) - sidebarWidth);
  const bottom = resolveSidePanelPlacement(getSidePanelPosition(), windowWidth, windowHeight) === 'bottom';

  const leaves = paneLeaves(stored.layout);
  const leafWidths = new Map<string, number>();
  const treeMin = stored.layout.type === 'split' ? paneNodeMinimumSize(stored.layout) : null;
  const singlePane =
    narrowShell ||
    (treeMin !== null &&
      (workspaceWidth < treeMin.width || (windowHeight > 0 && windowHeight < treeMin.height)));
  if (singlePane) {
    const focused = leaves.find((leaf) => leaf.id === stored.focusedLeafId) ?? leaves[0];
    if (focused) leafWidths.set(focused.id, workspaceWidth);
  } else {
    const measure = (node: PaneNode, availWidth: number): void => {
      if (node.type === 'leaf') {
        leafWidths.set(node.id, availWidth);
        return;
      }
      if (node.direction === 'column') {
        measure(node.first, availWidth);
        measure(node.second, availWidth);
        return;
      }
      const firstMin = paneNodeMinimumSize(node.first).width;
      const secondMin = paneNodeMinimumSize(node.second).width;
      const ratio = clampPaneRatioForSizes(node.ratio, availWidth, firstMin, secondMin);
      const usable = Math.max(0, availWidth - PANE_SPLIT_HANDLE_WIDTH);
      const firstWidth = usable * ratio;
      measure(node.first, firstWidth);
      measure(node.second, Math.max(0, usable - firstWidth));
    };
    measure(stored.layout, workspaceWidth);
  }

  const storedDocks = readStoredPaneDocks(storage);
  const storedSurfaces = readStoredSessionSurfaces(storage);

  const orderedLeaves = stored.focusedLeafId
    ? [...leaves.filter((leaf) => leaf.id === stored.focusedLeafId), ...leaves.filter((leaf) => leaf.id !== stored.focusedLeafId)]
    : leaves;
  const ids: string[] = [];
  const seen = new Set<string>();
  for (const leaf of orderedLeaves) {
    const cellWidth = leafWidths.get(leaf.id);
    if (cellWidth === undefined) continue;
    const selection = paneActiveSelection(leaf);
    if (selection?.kind !== 'session' || seen.has(selection.id)) continue;
    if (sessionRailFit({ cellWidth, railPref: SESSION_RAIL_MIN_WIDTH }).width === 0) continue;
    if (dockCoversLeafInStore(storedDocks, storedSurfaces, leaf.id, selection.id, bottom, modeLayout.dockOpen)) continue;
    seen.add(selection.id);
    ids.push(selection.id);
  }
  return ids;
}

/** Starts the transcript read of every restored session before React mounts. The reads are
 *  speculative: a pane that joined a failed one would show "Session unavailable" for a read it
 *  never asked for. A remote renderer is skipped: its connect-time view sync already delivers them. */
export function startRestoredSessionReads(): void {
  if (isRemoteHostRenderer()) return;
  const sessionIds = restoredSessionIds();
  if (sessionIds.length === 0) return;
  markBootStage('restored-session-read');
  for (const sessionId of sessionIds) void requestSessionRead(sessionId, { speculative: true });
}
