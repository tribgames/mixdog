import type { TerminalReplayGrid } from '../shared/terminal-protocol';

/** Whether a terminal view's screen is complete: an attached PTY's scrollback
 *  replay is written into xterm asynchronously, and until that write settles
 *  the screen holds only part of it. */
export type ReplayTrackedView = {
  /** The attached PTY, set when the attach answers (before its replay is written). */
  id: string | null;
  /** The replay write still in flight (trackReplay). */
  replayPending: Promise<void> | null;
  writer: { writeReplay(replay: string, before?: () => void): Promise<void> };
  term?: { resize(cols: number, rows: number): void };
  /** The replay write parsed at the PTY's grids: until it settles nothing else resizes xterm (a fit or a followed grid waits). */
  gridReplay?: Promise<void> | null;
  /** The grid this view follows (terminal-size-owner); a claim made during a grid replay only records it here. */
  followSize?: { cols: number; rows: number } | null;
};

/** Writes a scrollback replay into the view, marking it incomplete
 *  (`replayPending`) until the write settles. With `grids` (the PTY's grid for
 *  each part, `terminalReplayGrids`) each part is parsed at its own grid, and
 *  xterm is left at the last one, the PTY's grid now, or at the grid it follows,
 *  which a claim made meanwhile only recorded: both before any output written
 *  after the replay is parsed. */
export function trackReplay(
  view: ReplayTrackedView,
  replay: string,
  before?: () => void,
  grids?: readonly TerminalReplayGrid[]
): Promise<void> {
  const { term } = view;
  const atGrids = Boolean(grids?.length && term);
  const written =
    grids?.length && term
      ? Promise.all([
          ...grids.map((grid, index) =>
            view.writer.writeReplay(replay.slice(grid.at, grids[index + 1]?.at ?? replay.length), () => {
              if (index === 0) before?.();
              term.resize(grid.cols, grid.rows);
            })
          ),
          view.writer.writeReplay('', () => {
            const follow = view.followSize;
            if (follow) term.resize(follow.cols, follow.rows);
          }),
        ])
      : view.writer.writeReplay(replay, before);
  const write = written
    .then(() => undefined)
    .finally(() => {
      if (view.replayPending === write) view.replayPending = null;
      if (view.gridReplay === write) view.gridReplay = null;
    });
  view.replayPending = write;
  if (atGrids) view.gridReplay = write;
  return write;
}

/** The view paints complete in its mount frame: it holds an attached PTY whose
 *  replay is fully written, or the tab never ran (`hasSavedView` false: no
 *  scrollback to replay). A replay still being written is never complete. */
export function viewPaintsAtOnce(view: ReplayTrackedView | undefined, hasSavedView: boolean): boolean {
  if (view?.replayPending) return false;
  return Boolean(view?.id) || !hasSavedView;
}
