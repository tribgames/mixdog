// Where a part held over this window can go, and the mark on that place.
import type { SeparatePart, SeparatePlace, SeparatePoint } from '../../shared/separate-window';
import type { WorkspaceSelection } from '../nav-types';
import { dropZoneRect, type PaneDropAction, paneHierarchyCandidates, resolvePaneDropIntent } from '../pane-drop-intent';
import { paneDropDirection, paneHierarchyDropTarget, paneOuterDropZone } from '../pane-drop-zone';
import { canSplitPaneSize, paneActiveSelection } from '../pane-layout';
import type { PaneDropZone, usePaneWorkspace } from '../pane-workspace-state';
import { readSharedDockWidth } from '../pane-side-dock-model';
import { markSideViewDrop, sidePanelDropAt, type SideViewDrop } from '../side-view-drag';
import { navigationKey } from '../text-format';
import { conversationTab } from './draft-part';
import { type OutPart, outPart } from './out-parts';

/** The place as it is reached; `SeparatePlace` names it for the other process. */
export type Landing =
  | { to: 'home' }
  | { to: 'pane'; action: PaneDropAction }
  | { to: 'edge'; path: string; zone: PaneDropZone }
  | { to: 'dock'; leafId: string }
  | { to: 'rail'; leafId: string; land(): void };

type Box = { left: number; top: number; width: number; height: number };

export interface Aim {
  place: SeparatePlace;
  landing: Landing;
  mark: { rect: Box; insert?: boolean } | { side: SideViewDrop };
}

type Workspace = ReturnType<typeof usePaneWorkspace>;

/** The tab a conversation or the Studio is in the panes. */
export function tabOf(part: SeparatePart, entry?: OutPart): WorkspaceSelection | null {
  if (part.kind === 'conversation') return entry?.tab ?? conversationTab(part.sessionId);
  if (part.kind === 'studio') return entry?.tab ?? { kind: 'studio', id: 'studio' };
  return null;
}

const inside = (box: DOMRect, { x, y }: SeparatePoint) =>
  x >= box.left && x < box.right && y >= box.top && y < box.bottom;

const boxOf = ({ left, top, width, height }: Box): Box => ({ left, top, width, height });

function paneElement(leafId: string): HTMLElement | null {
  return (
    [...document.querySelectorAll<HTMLElement>('.pane-leaf[data-pane-id], .pane-cell[data-pane-id]')].find(
      (element) => element.dataset.paneId === leafId
    ) ?? null
  );
}

function aimTab(tab: WorkspaceSelection, point: SeparatePoint, workspace: Workspace, entry?: OutPart): Aim | null {
  const panel = document.querySelector<HTMLElement>('.main-panel');
  const target = document.elementFromPoint(point.x, point.y);
  if (!panel?.contains(target)) return null;
  const key = navigationKey(tab);
  const { leaves } = workspace;
  if (leaves.length > 1 && !target?.closest('.workspace-tabs-shell')) {
    const box = panel.getBoundingClientRect();
    const zone = paneOuterDropZone(box, point.x, point.y);
    const node = zone && paneHierarchyDropTarget(box, zone, point.x, point.y, paneHierarchyCandidates(panel, box));
    if (zone && node && canSplitPaneSize(paneDropDirection(zone), node.rect.width, node.rect.height)) {
      return {
        place: { zone },
        landing: { to: 'edge', path: node.path, zone },
        mark: { rect: boxOf(dropZoneRect({ zone, rect: node.rect as Box })) },
      };
    }
  }
  const intent = resolvePaneDropIntent(
    { kind: 'session', key, title: '', selection: tab, phase: 'move', x: point.x, y: point.y, target },
    workspace,
    panel
  );
  if (intent) {
    const { preview, action } = intent;
    const { leafId, zone } = preview;
    const home = entry?.home;
    const back =
      zone === 'center' &&
      home?.leafId === leafId &&
      home.filler !== undefined &&
      leaves.find((leaf) => leaf.id === leafId)?.activeKey === navigationKey(home.filler);
    return {
      place: { leafId, zone: zone === 'insert' ? 'center' : zone },
      landing: back ? { to: 'home' } : { to: 'pane', action },
      mark: { rect: dropZoneRect(preview), insert: zone === 'insert' },
    };
  }
  // Let go before it left its pane: back to where it is.
  const own = leaves.find((leaf) => leaf.tabs.some((other) => navigationKey(other) === key));
  const cell = own && (leaves.length > 1 ? paneElement(own.id) : panel)?.getBoundingClientRect();
  if (!own || !cell || !inside(cell, point)) return null;
  return { place: { leafId: own.id, zone: 'center' }, landing: { to: 'home' }, mark: { rect: boxOf(cell) } };
}

function aimPanel(
  part: Extract<SeparatePart, { sessionId: string }>,
  point: SeparatePoint,
  workspace: Workspace
): Aim | null {
  const { leaves } = workspace;
  const shows = (id: string) => {
    const front = leaves.find((leaf) => leaf.id === id);
    const selection = front && paneActiveSelection(front);
    return selection?.kind === 'session' && selection.id === part.sessionId;
  };
  const cells = leaves.flatMap((leaf) => {
    const box = (paneElement(leaf.id) ?? document.querySelector('.main-panel'))?.getBoundingClientRect();
    return box?.width ? [{ id: leaf.id, box }] : [];
  });
  const cell = cells.find(({ id }) => shows(id)) ?? cells.find(({ box }) => inside(box, point));
  if (!cell || !inside(cell.box, point)) return null;
  if (part.kind === 'terminal' && shows(cell.id)) {
    const side = sidePanelDropAt('terminal', point.x, point.y);
    if (side) {
      return {
        place: { leafId: cell.id, zone: 'rail' },
        landing: { to: 'rail', leafId: cell.id, land: side.land },
        mark: { side: side.drop },
      };
    }
  }
  return aimBeside(point, cell);
}

/** The side of a conversation in its cell, in this window or in the conversation's own. */
export function aimBeside(point: SeparatePoint, cell: { id: string; box: DOMRect }): Aim | null {
  const { box } = cell;
  const open = [...document.querySelectorAll<HTMLElement>('.pane-side-dock[data-open="true"]')]
    .find((dock) => dock.dataset.paneId === cell.id)
    ?.getBoundingClientRect();
  const width = Math.min(readSharedDockWidth(), box.width);
  const rect = open?.width ? boxOf(open) : { left: box.right - width, top: box.top, width, height: box.height };
  if (point.x < rect.left || (open && point.y < rect.top && open.top > box.top + box.height / 3)) return null;
  return { place: { leafId: cell.id, zone: 'dock' }, landing: { to: 'dock', leafId: cell.id }, mark: { rect } };
}

export function aimAt(key: string, part: SeparatePart, point: SeparatePoint, workspace: Workspace): Aim | null {
  const entry = outPart(key);
  const tab = tabOf(part, entry);
  if (tab) return aimTab(tab, point, workspace, entry);
  return 'sessionId' in part ? aimPanel(part, point, workspace) : null;
}

let overlay: HTMLElement | null = null;

export function markPlace(aim: Aim | null): void {
  const side = aim && 'side' in aim.mark ? aim.mark.side : null;
  markSideViewDrop(side);
  const room = aim && 'rect' in aim.mark ? aim.mark : null;
  if (!room) {
    overlay?.remove();
    overlay = null;
    return;
  }
  const look = room.insert ? 'pane-drop-overlay pane-drop-insert' : 'pane-drop-overlay';
  if (overlay && overlay.className !== look) {
    overlay.remove();
    overlay = null;
  }
  overlay ??= Object.assign(document.createElement('div'), { className: look });
  for (const edge of ['left', 'top', 'width', 'height'] as const) overlay.style[edge] = `${room.rect[edge]}px`;
  if (!overlay.isConnected) document.body.append(overlay);
}
