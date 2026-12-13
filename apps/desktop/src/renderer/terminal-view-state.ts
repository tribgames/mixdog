import type { Terminal } from '@xterm/xterm';

export interface TerminalViewState {
  cols: number;
  rows: number;
  scrollY: number;
  atBottom: boolean;
}

type TerminalViewStateSource = { term: Terminal };

const TERMINAL_VIEW_STATE_KEY = 'mixdog.desktop-terminal-view.v1';

/** Each tab's state as this window last wrote it, so an unchanged state never touches storage. */
const persistedTerminalViewStates = new Map<string, TerminalViewState>();

/** The per-terminal map every window shares under one key; unavailable or corrupt storage reads as empty. */
function readStoredTerminalViewStates(): Record<string, Partial<TerminalViewState>> {
  try {
    const parsed: unknown = JSON.parse(window.localStorage.getItem(TERMINAL_VIEW_STATE_KEY) || '{}');
    return parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed)
      ? (parsed as Record<string, Partial<TerminalViewState>>)
      : {};
  } catch {
    return {};
  }
}

/** Read fresh, change one tab's entry, write back: another window's entries are never overwritten from a stale copy. */
function updateStoredTerminalViewStates(update: (states: Record<string, Partial<TerminalViewState>>) => boolean): void {
  try {
    const states = readStoredTerminalViewStates();
    if (update(states)) window.localStorage.setItem(TERMINAL_VIEW_STATE_KEY, JSON.stringify(states));
  } catch {
    // Terminal geometry persistence is a convenience only.
  }
}

export function currentTerminalViewState(view: TerminalViewStateSource): TerminalViewState {
  const buffer = view.term.buffer.active;
  return {
    cols: view.term.cols,
    rows: view.term.rows,
    scrollY: buffer.viewportY,
    atBottom: buffer.viewportY >= buffer.baseY,
  };
}

/** A restore at the bottom ignores `scrollY`, so streaming output while pinned there changes nothing stored. */
export function terminalViewStateChanged(key: string, view: TerminalViewStateSource): boolean {
  const stored = persistedTerminalViewStates.get(key);
  const next = currentTerminalViewState(view);
  return (
    !stored ||
    stored.cols !== next.cols ||
    stored.rows !== next.rows ||
    stored.atBottom !== next.atBottom ||
    (!next.atBottom && stored.scrollY !== next.scrollY)
  );
}

export function readTerminalViewState(key: string): TerminalViewState | null {
  try {
    const state = readStoredTerminalViewStates()[key];
    if (
      !state ||
      typeof state.cols !== 'number' ||
      !Number.isFinite(state.cols) ||
      typeof state.rows !== 'number' ||
      !Number.isFinite(state.rows) ||
      typeof state.scrollY !== 'number' ||
      !Number.isFinite(state.scrollY)
    ) {
      return null;
    }
    return {
      cols: Math.max(2, Math.round(state.cols)),
      rows: Math.max(1, Math.round(state.rows)),
      scrollY: Math.max(0, Math.round(state.scrollY)),
      atBottom: state.atBottom === true,
    };
  } catch {
    return null;
  }
}

export function writeTerminalViewState(key: string, view: TerminalViewStateSource): void {
  if (!terminalViewStateChanged(key, view)) return;
  const next = currentTerminalViewState(view);
  persistedTerminalViewStates.set(key, next);
  updateStoredTerminalViewStates((states) => {
    states[key] = next;
    return true;
  });
}

export function clearTerminalViewState(key: string): void {
  persistedTerminalViewStates.delete(key);
  updateStoredTerminalViewStates((states) => {
    if (!Object.hasOwn(states, key)) return false;
    delete states[key];
    return true;
  });
}
