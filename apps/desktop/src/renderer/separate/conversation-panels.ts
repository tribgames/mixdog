// The side panels of a conversation, as they move between windows with it: they come along under `panels` of the
// conversation's handover, in both directions. A panel that has a window of its own stays there.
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

/** A panel of a conversation that is out goes to the window of that, which is given it by another `open`: one closed with a
 *  window of its own as it is opened next, or one with no place in the main window. (One let go over that window is given by
 *  `self.onPanel`.) */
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

/** The panels of each conversation that stand elsewhere than beside it: in a window of their own, as a guest in the main
 *  window, or closed, with what they had waiting in that. Its window asks the main one for them (`open-view`) instead of showing them a second time. */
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

const awayListeners = new Set<() => void>();
export function subscribePanelsAway(listener: () => void): () => void {
  const heard = (event: StorageEvent) => event.key === PANELS_AWAY_KEY && listener();
  window.addEventListener('storage', heard);
  awayListeners.add(listener);
  return () => {
    window.removeEventListener('storage', heard);
    awayListeners.delete(listener);
  };
}

const readPanelsAway = (): string => {
  try {
    return window.localStorage.getItem(PANELS_AWAY_KEY) ?? '';
  } catch {
    return '';
  }
};

/** The panels that came to this window while the store still had them elsewhere: they arrive ahead of its next change. */
let came = { text: '', kinds: new Set<SeparatePanelKind>() };
export function panelCame(kind: SeparatePanelKind): void {
  const text = readPanelsAway();
  if (came.text !== text) came = { text, kinds: new Set() };
  came.kinds.add(kind);
  for (const listener of [...awayListeners]) listener();
}

/** In a conversation's window: whether this panel of it stands elsewhere. */
export function panelAway(kind: SeparatePanelKind, sessionId: string): boolean {
  const text = readPanelsAway();
  if (came.text === text && came.kinds.has(kind)) return false;
  try {
    const away = record(JSON.parse(text || '{}'))?.[sessionId];
    return Array.isArray(away) && away.includes(kind);
  } catch {
    return false;
  }
}

type Beside = Pick<ConversationPanels, 'open' | 'dock'> & { parts: PanelPart[] };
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
