// The side panels of a conversation, as they move between windows with it: they come along under `panels` of the
// conversation's handover, in both directions. A panel that has a window of its own stays there.
import { useSyncExternalStore } from 'react';

import type { SeparateHandover, SeparatePanelKind, SeparatePart } from '../../shared/separate-window';
import type { PaneDockHeld } from '../pane-side-dock-model';
import { flushEditorBackups } from '../use-editor-backup';

export type PanelPart = Extract<SeparatePart, { kind: SeparatePanelKind }>;

export interface ConversationPanels {
  /** What stands open beside it; null for nothing. */
  open: 'terminal' | 'browser' | 'visualize' | 'session-diff' | 'file' | 'files' | 'diff' | null;
  /** Its side files, their folder and its diff, as the pane's dock holds them. Unsaved text is in the editors' backups. */
  dock: PaneDockHeld | null;
  /** The terminal, the browser and Visualize, each with what its surface collected. */
  held: { part: PanelPart; handover: SeparateHandover }[];
}

/** A panel put back while its conversation is out, with no place in the main window: it goes to that window, which is given
 *  it by another `open`. (One let go over that window is given by `self.onPanel`.) */
export interface JoiningPanel {
  part: PanelPart;
  handover: SeparateHandover;
}

const record = (value: unknown): Record<string, unknown> | null =>
  value && typeof value === 'object' ? (value as Record<string, unknown>) : null;

export function panelsIn(handover: SeparateHandover): ConversationPanels | null {
  const panels = record(handover.panels);
  return panels && Array.isArray(panels.held) ? (panels as unknown as ConversationPanels) : null;
}

/** The panel in a handover a conversation's window is given while it stands. */
export function joiningIn(handover: SeparateHandover): JoiningPanel | null {
  const joins = record(handover.joins);
  return joins && record(joins.part) ? (joins as unknown as JoiningPanel) : null;
}

/** The panels of each conversation that stand elsewhere than beside it: in a window of their own, or as a guest in the main
 *  window. Its window asks the main one for them (`open-view`) instead of showing them a second time. */
const PANELS_AWAY_KEY = 'mixdog.desktop.panels-away.v1';
let published = '';
export function publishPanelsAway(away: Readonly<Record<string, readonly SeparatePanelKind[]>>): void {
  const text = JSON.stringify(away);
  if (text === published) return;
  published = text;
  try {
    window.localStorage.setItem(PANELS_AWAY_KEY, text);
  } catch {
    // The conversation's window takes every panel for its own.
  }
}

function subscribePanelsAway(listener: () => void): () => void {
  const heard = (event: StorageEvent) => event.key === PANELS_AWAY_KEY && listener();
  window.addEventListener('storage', heard);
  return () => window.removeEventListener('storage', heard);
}

const readPanelsAway = (): string => {
  try {
    return window.localStorage.getItem(PANELS_AWAY_KEY) ?? '';
  } catch {
    return '';
  }
};

/** In a conversation's window: those of its panels that stand elsewhere. */
export function usePanelsAway(sessionId: string): readonly SeparatePanelKind[] {
  const text = useSyncExternalStore(subscribePanelsAway, readPanelsAway);
  try {
    const away = record(JSON.parse(text || '{}'))?.[sessionId];
    return Array.isArray(away) ? away : [];
  } catch {
    return [];
  }
}

type KeptPanels = Pick<ConversationPanels, 'open' | 'dock'>;
/** What stood beside a conversation whose window was closed, until a pane of the main window shows it again. */
const KEPT_PANELS_KEY = 'mixdog.desktop.kept-panels.v1';
let kept: Map<string, KeptPanels> | null = null;
function keptMap(): Map<string, KeptPanels> {
  if (kept) return kept;
  try {
    kept = new Map(Object.entries(JSON.parse(window.localStorage.getItem(KEPT_PANELS_KEY) || '{}')));
  } catch {
    kept = new Map();
  }
  return kept;
}

/** Test seam: forgets what was read from this page's store. */
export function resetKeptPanels(): void {
  kept = null;
}

export const keptPanels = (sessionId: string): KeptPanels | undefined => keptMap().get(sessionId);

export function keepPanels(sessionId: string, panels: KeptPanels | null): void {
  const all = keptMap();
  if (panels) all.set(sessionId, { open: panels.open, dock: panels.dock });
  else if (!all.delete(sessionId)) return;
  try {
    if (all.size) window.localStorage.setItem(KEPT_PANELS_KEY, JSON.stringify(Object.fromEntries(all)));
    else window.localStorage.removeItem(KEPT_PANELS_KEY);
  } catch {
    // Kept as long as this page.
  }
}

type Beside = KeptPanels & { parts: PanelPart[] };
let besideOf: ((sessionId: string) => Beside) | null = null;
/** What this window has beside a conversation is told by the hooks that hold it. */
export function readPanelsBeside(source: ((sessionId: string) => Beside) | null): void {
  besideOf = source;
}

export async function collectPanels(
  sessionId: string,
  collect: (part: SeparatePart) => Promise<SeparateHandover>
): Promise<ConversationPanels | null> {
  const beside = besideOf?.(sessionId);
  if (!beside) return null;
  const [held] = await Promise.all([
    Promise.all(beside.parts.map(async (part) => ({ part, handover: await collect(part) }))),
    beside.dock?.files?.length ? flushEditorBackups() : undefined,
  ]);
  return { open: beside.open, dock: beside.dock, held };
}
