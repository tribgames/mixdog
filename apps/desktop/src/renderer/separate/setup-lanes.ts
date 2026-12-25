// What a conversation asks of this PC's settings while it stands in a window of its own: the main window, which has the
// rights for it, does it, and hears of the changes made there.
import { type SetupLaneSource, subscribeShownLanes } from '../app-shell-ui-open-request';
import type { Snapshot } from '../desktop-types';

export type SetupLane = Pick<Snapshot, 'setupUiRequest' | 'setupChanged'>;

const listeners = new Set<Parameters<SetupLaneSource>[0]>();

/** The lanes this window answers: those of the sessions it shows, and those of the conversations it has out. */
export const subscribeSetupLanes: SetupLaneSource = (listener) => {
  listeners.add(listener);
  const stop = subscribeShownLanes(listener);
  return () => {
    listeners.delete(listener);
    stop();
  };
};

/** In the main window: the lane of a conversation that stands in a window of its own. */
export function hearSetupLane(sessionId: string, snapshot: SetupLane): void {
  for (const listener of [...listeners]) listener({ sessionId, snapshot });
}

/** In the conversation's own window: `tell` gets each request and change of its lane once. */
export function forwardSetupLane(tell: (sessionId: string, lane: SetupLane) => void): () => void {
  const told = new Map<string, string>();
  return subscribeShownLanes(({ sessionId, snapshot }) => {
    const { setupUiRequest = null, setupChanged = null } = (snapshot ?? {}) as SetupLane;
    if (!setupUiRequest && !setupChanged) return;
    const mark = `${setupUiRequest?.id ?? ''} ${setupChanged?.seq ?? ''}`;
    if (told.get(sessionId) === mark) return;
    told.set(sessionId, mark);
    tell(sessionId, { setupUiRequest, setupChanged });
  });
}
