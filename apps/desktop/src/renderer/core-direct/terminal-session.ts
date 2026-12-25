import type { TerminalFeedPosition } from '../../shared/terminal-feed-reader';
import { terminalOf, type TerminalId } from '../../shared/terminal-protocol';

/** What the pane gets of a tab: its id, the screen up to the feed's position and who owns the size (never this window), and which
 *  terminal of the id that is (none from a core that predates terminal names). `replayGrids` and `spawned` are the core's, as it sent
 *  them (`terminalReplayGrids` reads the grids), as `conptyBuild` is; `spawned` belongs to one ensure call, never to an attach that
 *  several share. */
export type TerminalSession = {
  id: string;
  replay: string;
  sizeOwner?: { cols: number; rows: number; own: boolean };
  terminal?: TerminalId;
  replayGrids?: unknown;
  spawned?: true;
  conptyBuild?: unknown;
  /** `replay` is the screen another window handed over (CarriedTerminal), and the feed goes on from it. */
  carried?: true;
};

/** A terminal another window showed: what draws its screen at `position` of its feed again, for an xterm of that grid. */
export interface CarriedTerminal {
  position: TerminalFeedPosition;
  replay: string;
  cols: number;
  rows: number;
}

export function sessionOf(value: object): TerminalSession {
  const result = value as Record<string, unknown>;
  // The window is never a size owner: a phone's grid is followed, not claimed.
  const owner = result.sizeOwner as { cols?: unknown; rows?: unknown } | undefined;
  const terminal = terminalOf(result.terminal);
  return {
    id: String(result.id || ''),
    replay: String(result.replay || ''),
    ...(owner ? { sizeOwner: { cols: Number(owner.cols) || 0, rows: Number(owner.rows) || 0, own: false } } : {}),
    ...(terminal ? { terminal } : {}),
    ...(result.replayGrids !== undefined ? { replayGrids: result.replayGrids } : {}),
    ...(result.conptyBuild !== undefined ? { conptyBuild: result.conptyBuild } : {}),
    ...(result.spawned === true ? { spawned: true as const } : {}),
  };
}

/** Raised when an in-flight attach is invalidated by a detach or dispose before it settles. */
export class TerminalAttachCancelledError extends Error {
  constructor(id: string) {
    super(`Terminal feed attach for ${id} was cancelled.`);
    this.name = 'TerminalAttachCancelledError';
  }
}

export const isTerminalAttachCancelled = (error: unknown): boolean => error instanceof TerminalAttachCancelledError;
