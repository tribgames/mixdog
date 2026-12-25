import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import { conversationRowsEqual } from './desktop-snapshot-store';
import type { Snapshot } from './desktop-types';
import { remoteCatchUpPending, subscribeRemoteCatchUp } from './remote-catch-up';
import { restoreParsesAhead } from './restore-parse-ahead';

/** How long a return waits for its parses before it shows what it has: the worker host can leave a request unanswered
 *  indefinitely (markdown-worker-host.ts serialises its requests and times out only idle workers). */
const RETURN_PARSE_BOUND_MS = 600;

type Hold = { sessionId: string; kept: Snapshot; returned: boolean };
type HoldState = {
  hold: Hold | null;
  restoreRevision: number;
  /** The lane the last hold let go of. */
  released: Snapshot | null;
};

type SetHoldState = (update: (current: HoldState) => HoldState) => void;

type ReturnHold = {
  /** The lane the transcript's rows show: the one they last committed before the page was hidden, while held. */
  lane: Snapshot | null;
  held: boolean;
  /** Moves on the commit that shows the lane the return waited for: the conversation paints it as one restore. */
  restoreRevision: number;
};

/** The hold's long-lived callbacks are built outside the hook: V8 gives every closure of one hook call the same scope,
 *  so one created inside it keeps that render's lane alive for as long as the pane is mounted. */
function followVisibility(
  setState: SetHoldState,
  committed: { current: { sessionId: string; lane: Snapshot | null } }
) {
  const onVisibility = (): void => {
    const hidden = document.visibilityState === 'hidden';
    setState((current) => {
      const { hold: was } = current;
      if (hidden) {
        if (was) return was.returned ? { ...current, hold: { ...was, returned: false } } : current;
        const { sessionId: id, lane: kept } = committed.current;
        return id && kept ? { ...current, hold: { sessionId: id, kept, returned: false } } : current;
      }
      return was && !was.returned ? { ...current, hold: { ...was, returned: true } } : current;
    });
  };
  document.addEventListener('visibilitychange', onVisibility);
  return () => document.removeEventListener('visibilitychange', onVisibility);
}

function holdReleaser(setState: SetHoldState, latest: { current: Snapshot | null }) {
  return (from: Hold): void => {
    setState((current) => {
      if (current.hold !== from) return current;
      const changed = !conversationRowsEqual(latest.current, from.kept);
      return { hold: null, restoreRevision: current.restoreRevision + (changed ? 1 : 0), released: from.kept };
    });
  };
}

/** The transcript's rows across the page's absence (a minimised window, a backgrounded phone app): from the moment the
 *  document is hidden they keep the lane they last committed. Once visible again they keep it while the phone's feed
 *  still holds the session's catch-up (remote-catch-up.ts; meanwhile the store has nothing newer for it), then until the
 *  settled replies of the latest lane are parsed (`restore-parse-ahead.ts`) or `RETURN_PARSE_BOUND_MS` passed, and then
 *  show that lane in one commit. The store and everything else the pane shows stay live; a re-hide during the wait
 *  cancels it. */
export function useReturnHold(
  sessionId: string,
  lane: Snapshot | null,
  parsesAhead: (next: Snapshot | null, shown: Snapshot | null) => Promise<unknown> | null = restoreParsesAhead
): ReturnHold {
  const [state, setState] = useState<HoldState>({ hold: null, restoreRevision: 0, released: null });
  const committed = useRef<{ sessionId: string; lane: Snapshot | null }>({ sessionId, lane: null });
  // The first state of the PC over what the phone stored of its last view (remote-stored-view.ts) is a return as well: the
  // stored rows stay until the PC's are ready to take their place in one commit.
  const stood = committed.current;
  const { hold } = state;
  if (
    !hold &&
    stood.sessionId === sessionId &&
    stood.lane?.transcriptStored &&
    stood.lane !== state.released &&
    lane &&
    !lane.transcriptStored &&
    document.visibilityState !== 'hidden'
  )
    setState({ ...state, hold: { sessionId, kept: stood.lane, returned: true } });
  const active = hold !== null && hold.sessionId === sessionId;
  const shown = active ? hold.kept : lane;
  const latest = useRef(lane);
  latest.current = lane;
  useLayoutEffect(() => {
    committed.current = { sessionId, lane: shown };
  });
  useEffect(() => followVisibility(setState, committed), []);
  const [release] = useState(() => holdReleaser(setState, latest));
  // A hold of another session than the one now shown says nothing of it.
  useEffect(() => {
    if (hold && hold.sessionId !== sessionId)
      setState((current) => (current.hold === hold ? { ...current, hold: null } : current));
  }, [hold, sessionId]);
  const returned = active && hold.returned ? hold : null;
  const catchingUp = useSyncExternalStore(subscribeRemoteCatchUp, () =>
    returned ? remoteCatchUpPending(sessionId) : false
  );
  const waiting = returned && !catchingUp ? returned : null;
  // A newer lane during the wait replaces the one waited for; the bound runs from the start of the wait.
  useEffect(() => {
    if (!waiting) return undefined;
    const parses = conversationRowsEqual(lane, waiting.kept) ? null : parsesAhead(lane, waiting.kept);
    if (!parses) {
      release(waiting);
      return undefined;
    }
    let current = true;
    const settled = (): void => {
      if (current) release(waiting);
    };
    parses.then(settled, settled);
    return () => {
      current = false;
    };
  }, [waiting, lane, parsesAhead, release]);
  useEffect(() => {
    if (!waiting) return undefined;
    const timer = window.setTimeout(() => release(waiting), RETURN_PARSE_BOUND_MS);
    return () => window.clearTimeout(timer);
  }, [waiting, release]);
  return { lane: shown, held: active, restoreRevision: state.restoreRevision };
}
