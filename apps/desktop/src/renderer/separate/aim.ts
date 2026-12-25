// Where a part held over this window can go, and the mark on that place: the title rows take it, and the edges of what is
// split. Elsewhere its window stands free over this one.
import {
  SEPARATE_EDGE_PX,
  type SeparatePanelKind,
  type SeparatePart,
  type SeparatePlace,
  type SeparatePoint,
} from '../../shared/separate-window';
import type { WorkspaceSelection } from '../nav-types';
import { dropZoneRect, type PaneDropAction, paneHierarchyCandidates, resolvePaneDropIntent } from '../pane-drop-intent';
import { paneDropDirection, paneHierarchyDropTarget } from '../pane-drop-zone';
import { canSplitPaneSize, paneActiveSelection } from '../pane-layout';
import type { PaneDropZone, usePaneWorkspace } from '../pane-workspace-state';
import { paneDockSheetWidth } from '../pane-side-dock-layout';
import { paneDockWidth } from '../pane-side-dock-width';
import { markSideViewDrop, sidePanelDropAt, type SideViewDrop } from '../side-view-drag';
import { navigationKey } from '../text-format';
import { conversationTab } from './draft-part';
import type { PanelPart } from './conversation-panels';
import { type OutPart, outPart } from './out-parts';

/** The place as it is reached; `SeparatePlace` names it for the other process. */
export type Landing =
  | { to: 'home' }
  /** Given up: closed, as it was. */
  | { to: 'shut' }
  | { to: 'pane'; action: PaneDropAction }
  | { to: 'edge'; path: string; zone: PaneDropZone }
  | { to: 'dock'; leafId: string }
  | { to: 'rail'; leafId: string; land(): void };

type Box = { left: number; top: number; width: number; height: number };

export interface Aim {
  place: SeparatePlace;
  landing: Landing;
  mark: { rect: Box; insert?: boolean } | { side: SideViewDrop };
  /** Reached at an edge, not at a title. */
  edge?: true;
}

type Workspace = ReturnType<typeof usePaneWorkspace>;

/** The tab a conversation or the Studio is in the panes. */
export function tabOf(part: SeparatePart, entry?: OutPart): WorkspaceSelection | null {
  if (part.kind === 'conversation') return entry?.tab ?? conversationTab(part.sessionId);
  if (part.kind === 'studio') return entry?.tab ?? { kind: 'studio', id: 'studio' };
  return null;
}

type Sides = Pick<DOMRect, 'left' | 'right' | 'top' | 'bottom'>;

const inside = (box: Sides, { x, y }: SeparatePoint) =>
  x >= box.left && x < box.right && y >= box.top && y < box.bottom;

/** The edge of `box` the point is at, from within. */
function edgeAt(box: Sides, { x, y }: SeparatePoint): PaneDropZone | null {
  const off = { left: x - box.left, right: box.right - x, top: y - box.top, bottom: box.bottom - y };
  const nearest = (['left', 'right', 'top', 'bottom'] as const).reduce((near, side) =>
    off[side] < off[near] ? side : near
  );
  return off[nearest] >= 0 && off[nearest] < SEPARATE_EDGE_PX ? nearest : null;
}

const TITLE_ROW = '.workspace-tabs-shell';

/** A pane under its title row. */
function bodyOf(pane: Element): Sides {
  const { left, right, top, bottom } = pane.getBoundingClientRect();
  const title = pane.querySelector(TITLE_ROW)?.getBoundingClientRect();
  return { left, right, bottom, top: title?.height ? title.bottom : top };
}

/** Whether the point is at an edge of a pane, taken there or not. */
export function atAnEdge(point: SeparatePoint): boolean {
  return [...document.querySelectorAll('.main-panel, .pane-leaf')].some((pane) => edgeAt(bodyOf(pane), point) !== null);
}

/** The middle of an edge: a drop there takes that side, whatever third of it the pointer is at. */
function middleOf(edge: PaneDropZone, { left, right, top, bottom }: Sides): SeparatePoint {
  const middle = { x: (left + right) / 2, y: (top + bottom) / 2 };
  if (edge === 'left') return { ...middle, x: left };
  if (edge === 'right') return { ...middle, x: right };
  return { ...middle, y: edge === 'top' ? top : bottom };
}

/** The title row of a panel that is not open yet. */
const PANEL_TITLE_PX = 40;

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
  if (!panel || !target || !panel.contains(target)) return null;
  const pane = target.closest('.pane-leaf') ?? panel;
  const title = target.closest(TITLE_ROW);
  return title
    ? aimTitle(tab, { point, target, title, pane, panel }, workspace, entry)
    : aimEdge(tab, { point, target, pane, panel }, workspace);
}

interface Pointed {
  point: SeparatePoint;
  target: Element;
  pane: Element;
  panel: HTMLElement;
}

/** Over the title of a pane the part goes into that pane: between its tabs, or to where it was. */
function aimTitle(
  tab: WorkspaceSelection,
  { point, target, title, pane, panel }: Pointed & { title: Element },
  workspace: Workspace,
  entry?: OutPart
): Aim | null {
  const key = navigationKey(tab);
  const { leaves } = workspace;
  const whole = { rect: boxOf(pane.getBoundingClientRect()) };
  const intent = resolvePaneDropIntent(
    { kind: 'session', key, title: '', selection: tab, phase: 'move', ...point, target },
    workspace,
    panel
  );
  if (!intent) {
    // Let go before it left its pane: back to where it is.
    const own = leaves.find((leaf) => leaf.tabs.some((other) => navigationKey(other) === key));
    if (!own || (leaves.length > 1 ? paneElement(own.id) : panel) !== pane) return null;
    return { place: { leafId: own.id, zone: 'center' }, landing: { to: 'home' }, mark: whole };
  }
  const { preview, action } = intent;
  const { leafId } = preview;
  const home = entry?.home;
  const back =
    home?.leafId === leafId &&
    home.filler !== undefined &&
    leaves.find((leaf) => leaf.id === leafId)?.activeKey === navigationKey(home.filler);
  return {
    place: { leafId, zone: 'center' },
    landing: back ? { to: 'home' } : { to: 'pane', action },
    mark:
      !back && preview.zone === 'insert' && title.querySelector('.workspace-tab')
        ? { rect: dropZoneRect(preview), insert: true }
        : whole,
  };
}

/** At an edge the part takes that side: of all the panes that share it, or of the one. */
function aimEdge(tab: WorkspaceSelection, { point, target, pane, panel }: Pointed, workspace: Workspace): Aim | null {
  const outer = workspace.leaves.length > 1 ? edgeAt(bodyOf(panel), point) : null;
  if (outer) {
    const box = panel.getBoundingClientRect();
    const node = paneHierarchyDropTarget(box, outer, point.x, point.y, paneHierarchyCandidates(panel, box));
    if (node && canSplitPaneSize(paneDropDirection(outer), node.rect.width, node.rect.height)) {
      return {
        place: { zone: outer },
        landing: { to: 'edge', path: node.path, zone: outer },
        mark: { rect: boxOf(dropZoneRect({ zone: outer, rect: node.rect as Box })) },
        edge: true,
      };
    }
  }
  const body = bodyOf(pane);
  const edge = edgeAt(body, point);
  const intent =
    edge &&
    resolvePaneDropIntent(
      {
        kind: 'session',
        key: navigationKey(tab),
        title: '',
        selection: tab,
        phase: 'move',
        ...middleOf(edge, body),
        target,
      },
      workspace,
      panel
    );
  if (!intent) return null;
  const { preview, action } = intent;
  // Too small to split.
  if (preview.zone === 'center' || preview.zone === 'insert') return null;
  return {
    place: { leafId: preview.leafId, zone: preview.zone },
    landing: { to: 'pane', action },
    mark: { rect: dropZoneRect(preview) },
    edge: true,
  };
}

/** At the line a view would stand at: over the part there, or under it. */
function nearLine({ half, edge }: SideViewDrop, { y }: SeparatePoint): boolean {
  const line = edge === 'top' ? half.top + half.height : half.top;
  return Math.abs(y - line) < SEPARATE_EDGE_PX;
}

function aimPanel(part: PanelPart, point: SeparatePoint, workspace: Workspace): Aim | null {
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
    if (side && nearLine(side.drop, point)) {
      return {
        place: { leafId: cell.id, zone: 'rail' },
        landing: { to: 'rail', leafId: cell.id, land: side.land },
        mark: { side: side.drop },
        edge: true,
      };
    }
  }
  return aimBeside(part.kind, point, cell);
}

/** The side of a conversation in its cell, in this window or in the conversation's own: at the title a panel has there, and at
 *  the cell's edge. The mark is as wide as the panel will be there. */
export function aimBeside(
  kind: SeparatePanelKind,
  point: SeparatePoint,
  cell: { id: string; box: DOMRect }
): Aim | null {
  const { box } = cell;
  const dock = [...document.querySelectorAll<HTMLElement>('.pane-side-dock')].find(
    ({ dataset }) => dataset.paneId === cell.id
  );
  const open = dock?.dataset.open === 'true' ? dock : undefined;
  const shown = open?.getBoundingClientRect();
  const stands = shown?.width ? shown : box;
  const width = paneDockSheetWidth(dock?.parentElement?.clientWidth || box.width, paneDockWidth(kind));
  const beside = { left: stands.right - width, top: stands.top, width, height: stands.height };
  const rect = shown?.width ? boxOf(shown) : beside;
  const title = open?.querySelector('.dock-header-row')?.getBoundingClientRect();
  const row = title?.height || PANEL_TITLE_PX;
  const atTitle =
    point.x >= rect.left && point.x < rect.left + rect.width && point.y >= rect.top && point.y < rect.top + row;
  const below = rect.top > box.top + box.height / 3;
  const atEdge = (below ? box.bottom - point.y : box.right - point.x) <= SEPARATE_EDGE_PX;
  if (!atTitle && !atEdge) return null;
  return {
    place: { leafId: cell.id, zone: 'dock' },
    landing: { to: 'dock', leafId: cell.id },
    mark: { rect: open?.dataset.placement === 'bottom' ? rect : beside },
    ...(atTitle ? {} : { edge: true }),
  };
}

export function aimAt(key: string, part: SeparatePart, point: SeparatePoint, workspace: Workspace): Aim | null {
  const entry = outPart(key);
  const tab = tabOf(part, entry);
  if (tab) return aimTab(tab, point, workspace, entry);
  return part.kind === 'terminal' || part.kind === 'browser' || part.kind === 'visualize'
    ? aimPanel(part, point, workspace)
    : null;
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
