import { useEffect, useState } from 'react';
import { confirmText } from './confirm-text';
import { confirmAction } from './app-confirm';
import { t } from './i18n';
import { publishReviewInvalidation, subscribeReviewInvalidation } from './review-invalidation';
import { decodeTurnChangesReply, turnUndoSummary, turnUndoToastText } from './turn-changes-model';
import type { useSessionDiffRefresh } from './use-session-diff-refresh';

/** The files a composer revert reply says it left as they were, with the card's reasons; '' when
 *  it left none. */
export function composerRevertLeftAlone(reply: unknown): string {
  const value = (reply as { value?: unknown } | null | undefined)?.value;
  const decoded = value && typeof value === 'object' ? decodeTurnChangesReply({ ...value, status: 'ready' }) : null;
  if (!decoded?.undoResult) return '';
  const summary = turnUndoSummary(decoded, false, '');
  return summary.leftAlone.length ? turnUndoToastText(summary) : '';
}

/** The session diff spans turns and has no revert contract: only the latest
 *  turn's files can be restored, and only against that turn's checkpoint,
 *  exactly like TurnReview. While a turn runs nothing is revertable. */
export function useSessionDiffRevert({
  sessionId,
  active,
  busy,
  reviewKey,
  refresh,
  setRevertError,
}: {
  sessionId: string;
  active: boolean;
  busy: boolean;
  /** Moves only when the latest turn's review can (useSessionChanges turnReviewKey). */
  reviewKey: string;
  refresh: ReturnType<typeof useSessionDiffRefresh>['refresh'];
  setRevertError(message: string): void;
}) {
  const [turnReview, setTurnReview] = useState<{ checkpointId: string; paths: ReadonlySet<string> } | null>(null);
  // Bumped by a revert of this session made anywhere (this pane, the turn
  // review, the turn changes card): it changes the review's files without a
  // new checkpoint or history epoch.
  const [reverts, setReverts] = useState(0);
  useEffect(() => {
    if (!sessionId) return;
    return subscribeReviewInvalidation(sessionId, () => setReverts((count) => count + 1));
  }, [sessionId]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: reviewKey and reverts re-read the turn review when they move
  useEffect(() => {
    setTurnReview(null);
    if (!active || !sessionId || busy) return;
    let stale = false;
    void window.mixdogDesktop
      .invokeCapability?.({ capability: 'getTurnReviewDiff', args: [{ summary: true }], sessionId })
      .then((reply) => {
        const value = reply?.value as { checkpointId?: unknown; files?: unknown } | null | undefined;
        const files = Array.isArray(value?.files) ? (value.files as Array<{ path?: unknown }>) : [];
        const checkpointId = typeof value?.checkpointId === 'string' ? value.checkpointId : '';
        if (stale || !checkpointId) return;
        setTurnReview({ checkpointId, paths: new Set(files.map((file) => String(file?.path ?? ''))) });
      })
      .catch(() => {});
    return () => {
      stale = true;
    };
  }, [active, sessionId, busy, reviewKey, reverts]);
  const canRevertPath = (path: string) => Boolean(!busy && turnReview?.paths.has(path));
  const revertFile = (path: string) => {
    if (!turnReview || !canRevertPath(path)) return;
    const { checkpointId } = turnReview;
    void confirmAction(
      t('Revert {{file}} to the start of the turn? This discards its changes.', { file: confirmText(path) }),
      { danger: true, confirmLabel: t('Revert') }
    ).then((approved) => {
      if (!approved) return;
      setRevertError('');
      return window.mixdogDesktop
        .invokeCapability?.({
          capability: 'revertTurnReviewFile',
          args: [path, checkpointId],
          sessionId,
        })
        .then((reply) => {
          const leftAlone = composerRevertLeftAlone(reply);
          if (leftAlone) setRevertError(leftAlone);
          publishReviewInvalidation(sessionId);
          // Every Git surface (Source Control, the Changes chip) re-reads.
          window.dispatchEvent(new Event('mixdog:git-changed'));
          return refresh(true);
        })
        .catch((reason: unknown) => setRevertError(reason instanceof Error ? reason.message : String(reason)));
    });
  };
  return { canRevertPath, revertFile };
}
