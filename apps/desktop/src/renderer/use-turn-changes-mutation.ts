import { useEffect, useRef, useState } from 'react';
import type { ScreenNotice } from './ErrorNotice';
import { publishReviewInvalidation } from './review-invalidation';
import { showTurnUndoToast } from './turn-changes-lines';
import {
  invokeTurnChanges,
  REAPPLY_TURN_CHANGES_CAPABILITY,
  REVERT_TURN_CHANGES_CAPABILITY,
  type TurnChangesCapability,
  type TurnChangesReply,
  type TurnUndoSummary,
  turnUndoSummary,
} from './turn-changes-model';
import { turnChangesRefusal } from './turn-changes-refusal';

/** Undo / Reapply calls, their error, and the per-file confirm step. */
export function useTurnChangesMutation({
  sessionId,
  checkpointId,
  busy,
  adopt,
  invalidate,
}: {
  sessionId: string;
  checkpointId: string;
  busy: boolean;
  adopt(next: TurnChangesReply): void;
  invalidate(): void;
}) {
  const [confirmFile, setConfirmFile] = useState('');
  const [mutating, setMutating] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  const [result, setResult] = useState<TurnUndoSummary | null>(null);
  // An answer landing after the card that asked is gone (the session switched, the row left) still reaches the user.
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const mutate = (revision: number, capability: TurnChangesCapability, file: string | null, success: string) => {
    if (mutating || busy) return;
    setMutating(true);
    setError('');
    setResult(null);
    setConfirmFile('');
    void invokeTurnChanges(capability, [checkpointId, file, revision], sessionId)
      .then((next) => {
        adopt(next);
        // The worktree moved: every Git surface (Source Control, the Changes chip) re-reads.
        window.dispatchEvent(new Event('mixdog:git-changed'));
        publishReviewInvalidation(sessionId);
        const summary = turnUndoSummary(next, capability === REAPPLY_TURN_CHANGES_CAPABILITY, success);
        if (mounted.current) setResult(summary);
        else showTurnUndoToast(summary);
      })
      .catch((reason: unknown) => {
        // The runtime refuses a stale revision (another client changed the
        // turn): keep the message and reread, so a retry uses the current one.
        setError(turnChangesRefusal(reason, capability !== REVERT_TURN_CHANGES_CAPABILITY));
        invalidate();
      })
      .finally(() => setMutating(false));
  };
  return { confirmFile, setConfirmFile, mutating, error, setError, result, setResult, mutate };
}
