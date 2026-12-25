import { disposeTerminalPane } from './lazy-widgets';
import { closeSessionTerminalTab } from './session-terminal-tabs';
import { forgetTerminalRun } from './terminal-run-status';

/** What the ✕ of a terminal tab does: the tab goes and its shell with it. Settles once the shell has ended; null when `id`
 *  is no tab of this window. */
export function endTerminalTab(sessionId: string, id: string): Promise<void> | null {
  if (!closeSessionTerminalTab(sessionId, id)) return null;
  forgetTerminalRun(sessionId, id);
  // Dispose after the pane has unmounted so its cleanup cannot re-persist
  // the disposed terminal's view state.
  return new Promise((resolve) => setTimeout(() => resolve(disposeTerminalPane(id)), 0));
}
