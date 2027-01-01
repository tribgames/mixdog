import type React from 'react';
import { memo, useCallback, useRef, useSyncExternalStore } from 'react';
import type { Snapshot } from './desktop-types';
import { defaultSessionLaneStore } from './session-lane-store';
import { SurfaceActiveContext, SurfaceCatchUpContext } from './surface-activity';

const turnOf = (lane: Snapshot | null): string =>
  [
    Boolean(lane?.busy),
    Boolean(lane?.commandBusy),
    lane?.turnId ?? '',
    ...[lane?.toolApproval, lane?.toolApprovalResult, lane?.shownApprovalResult].map((told) => String(told?.id ?? '')),
    // The questions of sessions it handed work to, each until its record lands.
    ...(lane?.handoffQuestions ?? []).map(({ id, record }) => `${id}:${typeof record}`),
  ].join('\0');

const Kept = memo(
  function Kept({ children }: { hidden: boolean; selectionKey: string; children: React.ReactNode }) {
    return <>{children}</>;
  },
  (previous, next) => next.hidden && previous.hidden && previous.selectionKey === next.selectionKey
);

/** A pane's conversation, shown or kept behind what the pane shows. Hidden, the workspace draws it no more and its store
 *  readers stand still (surface-activity.ts `useReadWhileShown`), whatever the session streams. Only where a turn or a
 *  command of it begins or ends, or a request of it comes or is answered, is it drawn once: what that settles (a turn's
 *  previews, a message held for it, the release of the conversation, a browser a card had taken over) is not put off to
 *  the return. */
export function HideableConversation({
  hidden,
  selectionKey,
  sessionId,
  children,
}: {
  hidden: boolean;
  selectionKey: string;
  /** '' for a draft. */
  sessionId: string;
  children: React.ReactNode;
}): React.JSX.Element {
  const seen = useRef({ turn: '', count: 0 });
  const subscribe = useCallback(
    (listener: () => void) => (hidden && sessionId ? defaultSessionLaneStore.subscribe(sessionId, listener) : () => {}),
    [hidden, sessionId]
  );
  const read = (): number => {
    const turn = turnOf(sessionId ? defaultSessionLaneStore.get(sessionId) : null);
    if (turn !== seen.current.turn) seen.current = { turn, count: seen.current.count + (hidden ? 1 : 0) };
    return seen.current.count;
  };
  const catchUp = useSyncExternalStore(subscribe, read, read);
  return (
    <SurfaceActiveContext.Provider value={!hidden}>
      <SurfaceCatchUpContext.Provider value={catchUp}>
        <Kept hidden={hidden} selectionKey={selectionKey}>
          {children}
        </Kept>
      </SurfaceCatchUpContext.Provider>
    </SurfaceActiveContext.Provider>
  );
}
