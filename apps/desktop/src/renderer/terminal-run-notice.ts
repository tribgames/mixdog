import type { DesktopTerminalRunRequest } from '../shared/terminal-command';
import { recordChildSurfacePeek } from './child-surface-peeks';
import { separateSelf } from './separate/self';
import {
  type SessionBrowserPaneOwner,
  surfaceOwnerChain,
  type SurfaceOwnerSources,
  surfaceRevealTarget,
  surfaceSessionName,
} from './session-browser-policy';
import { activeSessionTerminalId } from './session-terminal-tabs';
import { handleTerminalRunRequest } from './terminal-command-request';

/** An agent's `terminal` run: its tabs are adopted quietly, and a sub-agent's leaves a "Terminal · View" line in its owner
 *  conversation. No dock opens, no selected surface or tab changes, and no reveal waits. */
export function noteAgentTerminalRun(
  request: DesktopTerminalRunRequest,
  owners: readonly SessionBrowserPaneOwner[],
  focusedLeafId: string,
  sources: SurfaceOwnerSources
): void {
  if (!request.sessionId) return;
  const chain = surfaceOwnerChain(request.sessionId, sources);
  const target = surfaceRevealTarget(owners, chain, focusedLeafId);
  // The runs of other conversations are the main window's to note.
  if (separateSelf() && !target.leafId) return;
  handleTerminalRunRequest(request);
  if (chain.length <= 1) return;
  const peekOwner = target.leafId ? target.sessionId : (chain.at(-1) ?? request.sessionId);
  if (peekOwner === request.sessionId) return;
  recordChildSurfacePeek(peekOwner, {
    childSessionId: request.sessionId,
    childName: surfaceSessionName(request.sessionId, sources),
    surface: 'terminal',
    title: '',
    tabId: request.terminalId || activeSessionTerminalId(request.sessionId),
    failed: '',
    at: Date.now(),
  });
}
