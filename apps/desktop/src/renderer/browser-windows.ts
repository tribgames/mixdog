import { separateKey } from '../shared/separate-window';
import { isElectronRenderer } from './remote-ui-projection';

/** The browser `SeparatePart`: a session's whole panel, or the tabs taken out of it. */
export interface BrowserPart {
  kind: 'browser';
  sessionId: string;
  tabIds?: string[];
}

/** A window of its own with a browser pane of the session: the browser alone, or beside its conversation. */
export type BrowserStand = BrowserPart | { kind: 'conversation'; sessionId: string };

/** What a pane is asked from outside it: an address to open, its import dialog, the agent's page again. */
export type BrowserPaneAsk =
  | { type: 'page'; url: string; newTab: boolean; requestId?: string }
  | { type: 'import' }
  | { type: 'reveal' };

type BrowserNote =
  | { type: 'who' }
  | { type: 'stands'; part: BrowserStand; on: boolean }
  | { type: 'asked'; key: string; ask: BrowserPaneAsk };

/** The part this window shows; null in the main window. */
let own: BrowserStand | null = null;
let answer: ((ask: BrowserPaneAsk) => void) | null = null;
/** The parts that stand in other windows. */
const away = new Map<string, BrowserStand>();
let channel: BroadcastChannel | null = null;
let stopEnded: (() => void) | undefined;

function take(note: BrowserNote): void {
  if (note.type === 'who') {
    if (own) tell({ type: 'stands', part: own, on: true });
  } else if (note.type === 'stands') {
    if (note.on) away.set(separateKey(note.part), note.part);
    else away.delete(separateKey(note.part));
  } else if (own && note.key === separateKey(own)) answer?.(note.ask);
}

function connected(): BroadcastChannel | null {
  if (channel || typeof window === 'undefined' || !window.BroadcastChannel || !isElectronRenderer()) return channel;
  channel = new window.BroadcastChannel('mixdog:browser');
  channel.onmessage = (event: MessageEvent) => take(event.data as BrowserNote);
  // A window that ends is gone before its page can say so.
  const separate = window.mixdogDesktop?.separate;
  if (separate && !separate.self)
    stopEnded = separate.on((event) => {
      if (event.type !== 'closed' && event.type !== 'putBack' && event.type !== 'moved') return;
      const part = away.get(event.key);
      if (!part) return;
      away.delete(event.key);
      tell({ type: 'stands', part, on: false });
    });
  // A window that loaded again learns what stands apart from it.
  channel.postMessage({ type: 'who' } satisfies BrowserNote);
  return channel;
}
connected();

function tell(note: BrowserNote): void {
  connected()?.postMessage(note);
}

/** This window shows `part`, and its pane is asked through it, until the returned call or the window's end. */
export function standBrowserPart(part: BrowserStand, asked: (ask: BrowserPaneAsk) => void): () => void {
  own = part;
  answer = asked;
  tell({ type: 'stands', part, on: true });
  const leave = () => tell({ type: 'stands', part, on: false });
  window.addEventListener('pagehide', leave);
  return () => {
    window.removeEventListener('pagehide', leave);
    leave();
    if (own === part) {
      own = null;
      answer = null;
    }
  };
}

/** `part` is shown in this window again, before the one it stood in says that it ended. */
export const takeBrowserPartBack = (part: BrowserStand): void => void away.delete(separateKey(part));

/** The window that has everything of the session's panel, when nothing of it is left here. */
async function holderOf(sessionId: string): Promise<BrowserStand | null> {
  const stands = [...away.values()].filter((part) => part.sessionId === sessionId);
  const parts = stands.filter((part) => part.kind === 'browser');
  const panel = parts.find((part) => !part.tabIds) ?? stands.find((part) => part.kind === 'conversation');
  if (panel) return panel;
  const tabs = (await window.mixdogDesktop?.browserPageMetadata?.(sessionId))?.tabs ?? [];
  return tabs.every((tab) => parts.some((part) => part.tabIds?.includes(tab.id))) ? (parts.at(-1) ?? null) : null;
}

/** Asks the pane where it stands: `here` when that is this window. */
export function askBrowserPane(sessionId: string, ask: BrowserPaneAsk, here: () => void): void {
  if (own?.kind === 'browser' || ![...away.values()].some((part) => part.sessionId === sessionId)) {
    here();
    return;
  }
  void holderOf(sessionId)
    .catch(() => null)
    .then((part) => (part ? tell({ type: 'asked', key: separateKey(part), ask }) : here()));
}

/** Test seam. */
export function resetBrowserWindows(): void {
  channel?.close();
  channel = null;
  stopEnded?.();
  stopEnded = undefined;
  own = null;
  answer = null;
  away.clear();
  connected();
}
