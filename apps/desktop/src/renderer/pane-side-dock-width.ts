// How wide a pane's side dock is for what stands in it: each thing has a default and a stored width of its own, the same
// in every pane.
import { useSyncExternalStore } from 'react';
import {
  commitWidthPref,
  PANE_DOCK_BROWSER_SURFACE,
  PANE_DOCK_FILE_SURFACE,
  PANE_DOCK_FILES_SURFACE,
  PANE_DOCK_TERMINAL_SURFACE,
  PANE_SIDE_DOCK_DEFAULT_WIDTH,
  PANE_SIDE_DOCK_DIFF_DEFAULT_WIDTH,
  PANE_SIDE_DOCK_DIFF_WIDTH_KEY,
  PANE_SIDE_DOCK_MAX_WIDTH,
  PANE_SIDE_DOCK_MIN_WIDTH,
  type PaneSideDockEntry,
  readStoredWidth,
} from './pane-side-dock-model';
import type { WorkbenchSideViewId } from './workbench-side-view-model';

/** What has a width: a surface of the dock, or a panel view. */
export type PaneDockContent = 'file' | 'diff' | WorkbenchSideViewId;

const WIDTH_KEY = 'mixdog.desktop.pane-side-dock-width.';
const TREE_DEFAULT_WIDTH = 320;
const LIST_DEFAULT_WIDTH = 340;
const WIDE_DEFAULT_WIDTHS: Partial<Record<PaneDockContent, number>> = {
  terminal: PANE_SIDE_DOCK_DEFAULT_WIDTH,
  'agent-session': PANE_SIDE_DOCK_DEFAULT_WIDTH,
  file: 560,
  browser: 640,
  visualize: 640,
};
/** The one width all of them had before, and the browser's own from before that: until a wide one is resized, it has
 *  the first of these that is stored. */
const FORMER_WIDTH_KEYS = [`${WIDTH_KEY}v2`, 'mixdog.desktop.pane-side-dock-browser-width.v1'];
/** Stored where the user took a width back: none, also where a former one is stored. */
const NO_WIDTH = 'default';

export function paneDockDefaultWidth(content: PaneDockContent): number {
  if (content === 'files') return TREE_DEFAULT_WIDTH;
  if (content === 'diff') return PANE_SIDE_DOCK_DIFF_DEFAULT_WIDTH;
  return WIDE_DEFAULT_WIDTHS[content] ?? LIST_DEFAULT_WIDTH;
}

/** How narrow the panel beside a diff becomes before the pair covers the conversation: the width the user gave it, while
 *  a default (`chosen` null) keeps no more than every panel had when they shared one. */
export function pairedPanelFloor(content: PaneDockContent, chosen: number | null): number {
  return chosen ?? Math.min(paneDockDefaultWidth(content), PANE_SIDE_DOCK_DEFAULT_WIDTH);
}

export function paneDockWidthKey(content: PaneDockContent): string {
  return content === 'diff' ? PANE_SIDE_DOCK_DIFF_WIDTH_KEY : `${WIDTH_KEY}${content}.v3`;
}

/** What the dock's column shows for `entry`: its surface, or the panel view, which a paired diff stands beside. */
export function paneDockContent(
  entry: Pick<PaneSideDockEntry, 'view' | 'surface' | 'files' | 'folder'>
): PaneDockContent {
  const { surface } = entry;
  if (surface === PANE_DOCK_BROWSER_SURFACE || surface === PANE_DOCK_TERMINAL_SURFACE) return surface;
  if (surface === PANE_DOCK_FILE_SURFACE && entry.files?.length) return surface;
  if (surface === PANE_DOCK_FILES_SURFACE && entry.folder) return surface;
  return entry.view ?? 'session-diff';
}

function isStored(key: string): boolean {
  try {
    return Boolean(window.localStorage.getItem(key));
  } catch {
    return false;
  }
}

function storedPaneDockWidth(content: PaneDockContent): number | null {
  const own = paneDockWidthKey(content);
  const keys = WIDE_DEFAULT_WIDTHS[content] ? [own, ...FORMER_WIDTH_KEYS] : [own];
  return readStoredWidth(keys.find(isStored) ?? own, PANE_SIDE_DOCK_MIN_WIDTH, PANE_SIDE_DOCK_MAX_WIDTH, null);
}

const widths = new Map<PaneDockContent, number | null>();
const listeners = new Set<() => void>();

function notify(): void {
  for (const listener of [...listeners]) listener();
}

/** Another window of the app changed one. */
function onStorage({ key }: StorageEvent): void {
  if (key !== null && key !== PANE_SIDE_DOCK_DIFF_WIDTH_KEY && !key.startsWith(WIDTH_KEY)) return;
  widths.clear();
  notify();
}

function subscribe(listener: () => void): () => void {
  if (listeners.size === 0) window.addEventListener('storage', onStorage);
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (listeners.size > 0) return;
    window.removeEventListener('storage', onStorage);
    widths.clear();
  };
}

/** The width the user gave it; null: none, so it has its default. */
function chosenPaneDockWidth(content: PaneDockContent): number | null {
  const held = widths.get(content);
  if (held !== undefined) return held;
  const width = storedPaneDockWidth(content);
  // Without a listener no other window's change is heard of.
  if (listeners.size > 0) widths.set(content, width);
  return width;
}

export function paneDockWidth(content: PaneDockContent): number {
  return chosenPaneDockWidth(content) ?? paneDockDefaultWidth(content);
}

/** Sets the width in every pane at once, null for its default again; `persist` once a resize ends. */
export function setPaneDockWidth(content: PaneDockContent, width: number | null, persist: boolean): void {
  const same = width === chosenPaneDockWidth(content);
  if (persist) commitWidthPref(paneDockWidthKey(content), width ?? NO_WIDTH);
  if (same || listeners.size === 0) return;
  widths.set(content, width);
  notify();
}

export function useChosenPaneDockWidth(content: PaneDockContent): number | null {
  const read = () => chosenPaneDockWidth(content);
  return useSyncExternalStore(subscribe, read, read);
}
