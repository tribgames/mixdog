import { type DesktopTerminalRunRequest, terminalCommandInput } from '../shared/terminal-command';
import {
  activeSessionTerminalId,
  adoptSessionTerminalTabs,
  openSessionTerminalTab,
  selectSessionTerminalTab,
  sessionTerminalId,
} from './session-terminal-tabs';
import { markTerminalRunUnseen } from './terminal-run-status';

type RevealListener = (sessionId: string) => void;
type InputListener = (input: string) => void;

const revealListeners = new Set<RevealListener>();
const availabilityListeners = new Set<() => void>();
const inputListeners = new Map<string, Set<InputListener>>();
interface QueuedInput {
  input: string;
}
const pendingInput = new Map<string, QueuedInput[]>();

interface TerminalFocusRequest {
  sessionId: string;
  terminalId?: string;
}

let pendingFocus: TerminalFocusRequest | null = null;
const activeFocusHandlers = new Map<string, () => void>();

function matchesTerminalFocus(request: TerminalFocusRequest, candidateId: string): boolean {
  if (request.terminalId) return request.terminalId === candidateId;
  if (!request.sessionId) return false;
  const activeId = activeSessionTerminalId(request.sessionId);
  if (activeId) return candidateId === activeId;
  const base = sessionTerminalId(request.sessionId);
  return candidateId === base || candidateId.startsWith(`${base}:`);
}

/** Explicit user action (toggle, shortcut, new tab, Run button, peek click):
 *  focus the terminal now if active, else once its pane mounts or activates. */
export function requestTerminalFocus(sessionId: string, terminalId?: string): void {
  const request: TerminalFocusRequest = { sessionId, ...(terminalId ? { terminalId } : {}) };
  for (const [id, focus] of activeFocusHandlers) {
    if (!matchesTerminalFocus(request, id)) continue;
    pendingFocus = null;
    focus();
    return;
  }
  pendingFocus = request;
}

/** Drops any unconsumed user focus request (e.g. dock dismissed before load). */
export function clearTerminalFocusRequest(sessionId?: string): void {
  if (!pendingFocus) return;
  if (!sessionId || pendingFocus.sessionId === sessionId) pendingFocus = null;
}

/** Registers a mounted, active TerminalPane so explicit user actions can focus it synchronously. */
export function registerActiveTerminalFocus(terminalId: string, focus: () => void): () => void {
  activeFocusHandlers.set(terminalId, focus);
  return () => {
    if (activeFocusHandlers.get(terminalId) === focus) activeFocusHandlers.delete(terminalId);
  };
}

/** True once when an explicit user action requested focus for `terminalId`. */
export function consumeTerminalFocus(terminalId: string): boolean {
  if (!pendingFocus || !matchesTerminalFocus(pendingFocus, terminalId)) return false;
  pendingFocus = null;
  return true;
}

export { sessionTerminalId };

/** True while a shell that can reveal a session terminal is mounted. */
export function terminalCommandRequestsAvailable(): boolean {
  return revealListeners.size > 0;
}

export function onTerminalCommandAvailabilityChanged(listener: () => void): () => void {
  availabilityListeners.add(listener);
  return () => {
    availabilityListeners.delete(listener);
  };
}

function notifyAvailabilityChanged(): void {
  for (const listener of availabilityListeners) listener();
}

export { terminalCommandInput };

function listedTabsFor(
  sessionId: string,
  terminalId?: string,
  tabs?: DesktopTerminalRunRequest['tabs']
): NonNullable<DesktopTerminalRunRequest['tabs']> {
  if (tabs) return tabs;
  const base = sessionTerminalId(sessionId);
  const ownTab = terminalId === base ? 1 : Number(terminalId?.slice(base.length + 1));
  return terminalId ? [{ id: terminalId, tab: ownTab }] : [];
}

/** User-initiated reveal (e.g. "View" on a run's transcript row):
 *  adopt any missing tabs, select `terminalId`, focus it, and open the dock. */
export function revealSessionTerminalTab(
  sessionId: string,
  terminalId?: string,
  tabs?: DesktopTerminalRunRequest['tabs']
): void {
  if (!sessionId) return;
  adoptSessionTerminalTabs(sessionId, listedTabsFor(sessionId, terminalId, tabs));
  if (terminalId) selectSessionTerminalTab(sessionId, terminalId);
  requestTerminalFocus(sessionId, terminalId);
  for (const listener of revealListeners) listener(sessionId);
}

/** Agent `terminal` run notice from the core: adopt the session's tabs quietly
 *  without opening the dock, switching tabs, or taking keyboard focus. */
export function handleTerminalRunRequest({ sessionId, terminalId, tabs }: DesktopTerminalRunRequest): void {
  if (!sessionId) return;
  adoptSessionTerminalTabs(sessionId, listedTabsFor(sessionId, terminalId, tabs));
  if (terminalId) markTerminalRunUnseen(sessionId, terminalId);
}

function deliverInput(entry: QueuedInput, listeners: Iterable<InputListener>): void {
  for (const listener of [...listeners]) listener(entry.input);
}

export function requestTerminalCommand(sessionId: string, command: string): void {
  if (!sessionId || !command.trim()) return;
  const terminalId = activeSessionTerminalId(sessionId) || openSessionTerminalTab(sessionId).id;
  const entry: QueuedInput = { input: terminalCommandInput(command) };
  const listeners = inputListeners.get(terminalId);
  if (listeners?.size) deliverInput(entry, listeners);
  else pendingInput.set(terminalId, [...(pendingInput.get(terminalId) || []), entry]);
  requestTerminalFocus(sessionId, terminalId);
  for (const listener of revealListeners) listener(sessionId);
}

export function onTerminalRevealRequested(listener: RevealListener): () => void {
  const wasAvailable = terminalCommandRequestsAvailable();
  revealListeners.add(listener);
  if (!wasAvailable) notifyAvailabilityChanged();
  return () => {
    if (revealListeners.delete(listener) && !terminalCommandRequestsAvailable()) notifyAvailabilityChanged();
  };
}

/** Subscribe a terminal to command input; input requested before the
 *  terminal was ready is delivered at once, in order. */
export function onTerminalCommandRequested(terminalId: string, listener: InputListener): () => void {
  let listeners = inputListeners.get(terminalId);
  if (!listeners) {
    listeners = new Set();
    inputListeners.set(terminalId, listeners);
  }
  listeners.add(listener);
  const pending = pendingInput.get(terminalId);
  if (pending) {
    pendingInput.delete(terminalId);
    for (const entry of pending) deliverInput(entry, [listener]);
  }
  return () => {
    listeners.delete(listener);
    if (!listeners.size) inputListeners.delete(terminalId);
  };
}
