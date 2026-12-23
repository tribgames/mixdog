import { useLayoutEffect, useMemo } from 'react';
import { type SessionWorkFacts, sessionWorkFacts } from './desktop-snapshot-store';
import { EMPTY_SNAPSHOT, type Snapshot } from './desktop-types';
import { defaultSessionLaneStore } from './session-lane-store';

/** What a session works on, for the footers of its turn ends (transcript-status.tsx useTurnEndWaiting): they hear it from
 *  the lane, and the conversation is not drawn again as it moves. */
export type SessionWork = {
  /** The session whose lane is heard; '' while the rows shown are not that lane's. */
  sessionId: string;
  /** The work of the lane as it stands; without one, as it was last heard. */
  of(lane: Snapshot | null): SessionWorkFacts;
};

function lastWorkOf(sessionId: string) {
  let last: SessionWorkFacts = EMPTY_SNAPSHOT;
  const of = (lane: Snapshot | null): SessionWorkFacts => {
    if (lane) last = sessionWorkFacts(lane);
    return last;
  };
  const hear = (): void => void of(defaultSessionLaneStore.get(sessionId));
  hear();
  return {
    of,
    follow() {
      hear();
      return defaultSessionLaneStore.subscribe(sessionId, hear);
    },
  };
}

/** `held`: the rows keep what the page left (conversation-return-hold.ts), and so does their work. `own`: the snapshot the
 *  rows are drawn from in place of a lane. */
export function useSessionWork(
  sessionId: string,
  { hidden, held, own }: { hidden: boolean; held: boolean; own: Snapshot | null }
): SessionWork {
  const kept = useMemo(() => lastWorkOf(sessionId), [sessionId]);
  const follows = Boolean(sessionId) && !hidden && !held && !own;
  // The last work is heard here too: no footer may be mounted as it moves.
  useLayoutEffect(() => (follows ? kept.follow() : undefined), [kept, follows]);
  return useMemo(
    () =>
      own ? { sessionId: '', of: () => sessionWorkFacts(own) } : { sessionId: held ? '' : sessionId, of: kept.of },
    [own, held, sessionId, kept]
  );
}
