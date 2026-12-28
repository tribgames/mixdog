// The parts of this window that stand in windows of their own, and where each belongs here.
import { useSyncExternalStore } from 'react';

import {
  type SeparateHandover,
  type SeparatePanelKind,
  type SeparatePart,
  type SeparateWindowsApi,
  separateKey,
} from '../../shared/separate-window';
import type { WorkspaceSelection } from '../nav-types';
import { paneDockOwnerOf } from '../pane-side-dock-model';
import type { CommandSurface } from '../slash-commands';
import { panelAway, type PanelPart, publishPanelsAway, subscribePanelsAway } from './conversation-panels';
import type { PaneHome } from './pane-places';
import {
  closedPanels,
  forgetClosedParts,
  keepClosedPart,
  loadClosedParts,
  onClosedPanels,
  reopenPanel,
  reopenTab,
  resetClosedParts,
} from './part-state';
import { separateSelf } from './self';
import type { SeparateReturn } from './surface';
import { canSeparate } from './surfaces';
import { panelTabOrders, subscribePanelTabOrders, tabsInOrder } from './tab-slide';

export interface OutPart {
  part: SeparatePart;
  /** Its window is there, its content still here: it is being read before it leaves. */
  leaving?: true;
  /** A conversation's or the Studio's tab, and the place it had. */
  tab?: WorkspaceSelection;
  home?: PaneHome;
  /** The conversation whose dock folded as the panel left it: the panel's own, or one that showed it for its own. */
  beside?: string;
  /** The agent put the panel away, and its window closes with that. */
  putAway?: true;
  /** Its session was deleted: what its window still leaves is not kept. */
  gone?: true;
  /** The panels that went along with a conversation. */
  panels?: readonly PanelPart[];
  /** The panels of a conversation that stand in this window while it is out. */
  guests?: readonly SeparatePanelKind[];
}

/** Outlives a reload of this page, not the window: a window made anew has every part in it. */
const OUT_PARTS_KEY = 'mixdog.desktop.out-parts.v1';

let entries: ReadonlyMap<string, OutPart> | null = null;
const listeners = new Set<() => void>();
/** The tabs each panel has, as last drawn, where no store of this page can tell. */
const panelTabs = new Map<string, readonly string[]>();
type TabSource = (sessionId: string) => readonly { id: string }[];
const tabSources = new Map<SeparatePanelKind, TabSource>();
export function readPanelTabs(kind: SeparatePanelKind, source: TabSource): void {
  tabSources.set(kind, source);
}
const tabsOf = (kind: SeparatePanelKind, sessionId: string): readonly string[] | undefined =>
  tabSources
    .get(kind)?.(sessionId)
    .map(({ id }) => id) ?? panelTabs.get(`${kind}:${sessionId}`);

function restored(): ReadonlyMap<string, OutPart> {
  if (!separateWindows()) return new Map();
  try {
    const stored = JSON.parse(window.sessionStorage.getItem(OUT_PARTS_KEY) || '[]') as OutPart[];
    return new Map(stored.map(({ leaving: _left, ...entry }) => [separateKey(entry.part), entry]));
  } catch {
    return new Map();
  }
}

const current = (): ReadonlyMap<string, OutPart> => {
  entries ??= restored();
  return entries;
};

function change(next: ReadonlyMap<string, OutPart>): void {
  entries = next;
  try {
    if (next.size) window.sessionStorage.setItem(OUT_PARTS_KEY, JSON.stringify([...next.values()]));
    else window.sessionStorage.removeItem(OUT_PARTS_KEY);
  } catch {
    // Without it a reload learns the parts from the windows themselves.
  }
  publishAway();
  for (const listener of [...listeners]) listener();
}

function publishAway(): void {
  if (separateWindows()) publishPanelsAway(panelsAway(current()));
}

function panelsAway(parts: ReadonlyMap<string, OutPart>): Record<string, SeparatePanelKind[]> {
  const away: Record<string, SeparatePanelKind[]> = {};
  for (const { part, guests } of parts.values()) {
    if (!('sessionId' in part)) continue;
    const { sessionId } = part;
    let own: SeparatePanelKind[] = [];
    // What a closed panel had waits in this window, which gives it along.
    if (part.kind === 'conversation') own = closedPanels(sessionId);
    // The last tab of a panel leaves nothing of it beside the conversation either.
    else if (!part.tabIds || ownWindow(part.kind, sessionId)) own = [part.kind];
    const kinds = new Set([...(away[sessionId] ?? []), ...(guests ?? []), ...own]);
    if (kinds.size) away[sessionId] = [...kinds];
  }
  return away;
}

/** The windows of the main window's parts; null where there are none, and in such a window itself. */
export function separateWindows(): SeparateWindowsApi | null {
  const bridge = typeof window === 'undefined' ? undefined : window.mixdogDesktop?.separate;
  return bridge && !bridge.self ? bridge : null;
}

export function setOutPart(key: string, entry: OutPart | null): void {
  if (!entry && !current().has(key)) return;
  const next = new Map(current());
  if (entry) next.set(key, entry);
  else next.delete(key);
  change(next);
}

export function notePutAway(kind: SeparatePanelKind, sessionId: string): void {
  for (const [key, entry] of current())
    if (entry.part.kind === kind && entry.part.sessionId === sessionId) setOutPart(key, { ...entry, putAway: true });
}

export const outPart = (key: string): OutPart | undefined => current().get(key);
export const outParts = (): readonly OutPart[] => [...current().values()];

export function useOutParts(): ReadonlyMap<string, OutPart> {
  return useSyncExternalStore(subscribeOutParts, current, current);
}
/** `panelWindow`, followed. */
export function usePanelWindow(kind: SeparatePanelKind, sessionId: string): string | null {
  const read = () => panelWindow(kind, sessionId);
  return useSyncExternalStore(subscribeOutParts, read, read);
}

function subscribeOutParts(listener: () => void): () => void {
  if (separateSelf()) return subscribePanelsAway(listener);
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

onClosedPanels(() => change(new Map(current())));

/** The panel was closed with its window and nobody has asked for it since. */
export const panelShut = (kind: SeparatePanelKind, sessionId: string): boolean =>
  closedPanels(sessionId).includes(kind);
/** `panelShut`, followed. */
export function usePanelShut(kind: SeparatePanelKind, sessionId: string): boolean {
  const read = () => panelShut(kind, sessionId);
  return useSyncExternalStore(subscribeOutParts, read, read);
}

const NO_TABS: ReadonlySet<string> = new Set();

/** The tabs of the panel that stand in windows of their own. */
export function outTabs(
  kind: SeparatePanelKind,
  sessionId: string,
  parts: ReadonlyMap<string, OutPart> = current()
): ReadonlySet<string> {
  const ids = [...parts.values()].flatMap(({ part, leaving }) =>
    part.kind === kind && part.sessionId === sessionId && !leaving ? (part.tabIds ?? []) : []
  );
  return ids.length ? new Set(ids) : NO_TABS;
}

/** The panel as this window shows it: `tabs` without those that stand elsewhere, in the user's order. */
export function useTabsHere<T extends { id: string }>(
  kind: SeparatePanelKind,
  sessionId: string,
  tabs: readonly T[]
): readonly T[] {
  const parts = useOutParts();
  const orders = useSyncExternalStore(subscribePanelTabOrders, panelTabOrders, panelTabOrders);
  const out = outTabs(kind, sessionId, parts);
  notePanelTabs(
    kind,
    sessionId,
    tabs.map((tab) => tab.id)
  );
  return tabsInOrder(out.size ? tabs.filter((tab) => !out.has(tab.id)) : tabs, orders[`${kind}:${sessionId}`]);
}

export function notePanelTabs(kind: SeparatePanelKind, sessionId: string, ids: readonly string[]): void {
  panelTabs.set(`${kind}:${sessionId}`, ids);
}

/** The window that has the panel, when nothing of it is left here: its own, or that of its conversation. */
export function panelWindow(kind: SeparatePanelKind, sessionId: string): string | null {
  const self = separateSelf();
  if (self)
    return self.part.kind === 'conversation' && panelAway(kind, sessionId) ? separateKey({ kind, sessionId }) : null;
  if (!current().size) return null;
  const own = ownWindow(kind, sessionId);
  if (own) return own;
  const key = separateKey({ kind: 'conversation', sessionId });
  const conversation = current().get(key);
  return conversation && !conversation.leaving && !conversation.guests?.includes(kind) ? key : null;
}

function ownWindow(kind: SeparatePanelKind, sessionId: string): string | null {
  const whole = separateKey({ kind, sessionId });
  const entry = current().get(whole);
  if (entry) return entry.leaving ? null : whole;
  const out = outTabs(kind, sessionId);
  const tabs = tabsOf(kind, sessionId);
  if (!out.size || tabs?.some((id) => !out.has(id))) return null;
  const own = [...current()].filter(([, { part }]) => part.kind === kind && part.sessionId === sessionId);
  // After a reload the panel's tabs are not known before it is drawn.
  if (!tabs && !own.some(([, { beside }]) => beside)) return null;
  const last = own.at(-1);
  return last?.[0] ?? null;
}

/** What a drag or the menu takes of a panel: `tabId` alone, or all that is left of it here. */
export function panelPart(kind: SeparatePanelKind, sessionId: string, tabId = ''): PanelPart {
  const out = outTabs(kind, sessionId);
  const here = (tabsOf(kind, sessionId) ?? []).filter((id) => !out.has(id));
  if (!out.size && (!tabId || here.length < 2)) return { kind, sessionId };
  return { kind, sessionId, tabIds: tabId ? [tabId] : here };
}

/** The panels that leave with their conversation, each as far as it stands in this window. */
export const panelsAlong = (sessionId: string): PanelPart[] =>
  (['terminal', 'browser', 'visualize'] as const).flatMap((kind) =>
    canSeparate(kind) && tabsOf(kind, sessionId)?.length && !panelWindow(kind, sessionId)
      ? [panelPart(kind, sessionId)]
      : []
  );

/** The window of the conversation or Studio `selection` names. */
export function tabWindow(selection: WorkspaceSelection): string | null {
  if (!current().size) return null;
  const key = tabKey(selection);
  return current().has(key) ? key : null;
}

function focusOut(key: string | null): boolean {
  if (key === null) return false;
  separateWindows()?.focus(key);
  return true;
}

const tabKey = (selection: WorkspaceSelection): string => {
  if (selection.kind === 'studio') return 'studio';
  const owner = paneDockOwnerOf(selection);
  return owner && separateKey({ kind: 'conversation', sessionId: owner });
};

/** Opens `surface` over the conversation in the window of its own it stands in. False: it stands in this one. */
export function openSurfaceOfOut(sessionId: string, surface: CommandSurface): boolean {
  if (!tabWindow({ kind: 'session', id: sessionId })) return false;
  separateWindows()
    ?.open({ kind: 'conversation', sessionId }, { surface })
    .catch(() => {});
  return true;
}
/** The surface the window of a conversation was asked to open. */
export const surfaceAsked = ({ surface }: SeparateHandover) => surface as CommandSurface | undefined;

/** Brings the part's window to the front in place of opening the part here. False: the part is this window's, which opens it
 *  now with what it had when it was closed. */
export function focusTabWindow(selection: WorkspaceSelection): boolean {
  if (focusOut(tabWindow(selection))) return true;
  reopenTab(tabKey(selection));
  return false;
}
export function focusPanelWindow(kind: SeparatePanelKind, sessionId: string): boolean {
  const key = panelWindow(kind, sessionId);
  // Only the main window brings another one forward.
  if (key) separateSelf()?.tell({ name: 'open-view', detail: { sessionId, view: kind }, raise: true });
  return focusOut(key) || !opensHere(kind, sessionId);
}

/** Whether the panel can be shown in this window, which does so now, with what it had when it was closed. */
export function opensHere(kind: SeparatePanelKind, sessionId: string, how?: SeparateReturn): boolean {
  if (panelWindow(kind, sessionId) !== null) return false;
  reopenPanel(kind, sessionId, how);
  publishAway();
  return true;
}

/** A page that was loaded again has its parts out or closed, and draws nothing before it can take them back. Null where there
 *  is nothing to wait for. */
export function partsLoaded(): Promise<unknown> | null {
  if (!separateWindows()) return null;
  return loadClosedParts(outParts().flatMap(({ part, panels = [] }) => [part, ...panels]))?.catch(() => {}) ?? null;
}

export function keepClosed(...entry: Parameters<typeof keepClosedPart>): void {
  keepClosedPart(...entry);
  publishAway();
}

/** The dock owners of each pane, with the conversations in windows of their own: the files they have open beside them stay
 *  theirs until they return. */
export function withTabsOut(owners: Record<string, string[]>): Record<string, string[]> {
  const [first] = Object.keys(owners);
  let next = owners;
  for (const { part, home, leaving } of current().values()) {
    if (part.kind !== 'conversation' || leaving || first === undefined) continue;
    const leafId = home && home.leafId in next ? home.leafId : first;
    next = { ...next, [leafId]: [...next[leafId], part.sessionId] };
  }
  return next;
}

/** Closes the windows of sessions whose tabs close. A conversation keeps what it had for its next opening; its panels
 *  are this window's again. */
export function closeWindowsOf(sessionIds: ReadonlySet<string>): void {
  for (const [key, { part, gone }] of current()) {
    if (!gone && 'sessionId' in part && sessionIds.has(part.sessionId))
      separateWindows()?.close(key, part.kind === 'conversation');
  }
}

/** Ends the windows of a deleted session, and drops what its closed ones left. */
export function forgetPartsOf(sessionId: string): void {
  for (const [key, entry] of current()) {
    if (!('sessionId' in entry.part) || entry.part.sessionId !== sessionId) continue;
    setOutPart(key, { ...entry, gone: true });
    separateWindows()?.close(key);
  }
  forgetClosedParts(sessionId);
}

/** Test seam: forgets what was read from this page's store. */
export function resetOutParts(): void {
  entries = null;
  panelTabs.clear();
  resetClosedParts();
}
