import { type Dispatch, type SetStateAction, useContext, useEffect } from 'react';
import { SteerContext } from './steer-actions';
import { restoreDraftHandoff } from './composer-attachment-restore';
import { reselectComposerSkill } from './composer-skill';
import { leavePromptHistory } from './use-composer-history';
import type { useComposerAttachments } from './use-composer-attachments';

type ComposerAttachmentsApi = ReturnType<typeof useComposerAttachments>;

/** A message taken back from the transcript (✕ on an unread bubble, an
 *  answer that did not go out) returns to this editor. While `held`, the
 *  transcript is the outgoing session's and this editor is not its own: none is lent. */
export function useComposerSteerHandoff({
  held,
  activeIdentityScope,
  recoveryScopeRef,
  draftRef,
  attachmentsRef,
  replaceAttachments,
  restoredAttachments,
  mergeRestoredAttachments,
  setDraft,
  historyNavigation,
  textarea,
  showNotice,
  keepSubmissionId,
}: {
  held: boolean;
  activeIdentityScope: { current: string };
  recoveryScopeRef: { current: string };
  draftRef: { current: string };
  attachmentsRef: ComposerAttachmentsApi['attachmentsRef'];
  replaceAttachments: ComposerAttachmentsApi['replaceAttachments'];
  restoredAttachments: ComposerAttachmentsApi['restoredAttachments'];
  mergeRestoredAttachments: ComposerAttachmentsApi['mergeRestoredAttachments'];
  setDraft: Dispatch<SetStateAction<string>>;
  historyNavigation: { current: { index: number; seed: string } };
  textarea: { current: HTMLTextAreaElement | null };
  showNotice: (notice: string) => void;
  keepSubmissionId: (submissionId: string) => void;
}) {
  const steer = useContext(SteerContext);
  useEffect(() => {
    if (!steer || held) return undefined;
    const handoff: typeof steer.draft.current = {
      scope: () => activeIdentityScope.current,
      recoveryScope: () => recoveryScopeRef.current,
      restore(value, { ifEmpty = false, replace = false, notice, submissionId } = {}) {
        const holdsNothing = !draftRef.current.trim() && attachmentsRef.current.length === 0;
        if (
          !restoreDraftHandoff(
            { draftRef, attachmentsRef, replaceAttachments, restoredAttachments, mergeRestoredAttachments, setDraft },
            value,
            { ifEmpty, replace }
          )
        )
          return false;
        reselectComposerSkill(activeIdentityScope.current, value.skill);
        // Only a draft that is that message alone resends it; one joined to typed text is a new message.
        if (submissionId && (holdsNothing || replace)) keepSubmissionId(submissionId);
        leavePromptHistory(historyNavigation, attachmentsRef.current);
        if (notice) showNotice(notice);
        window.setTimeout(() => textarea.current?.focus(), 0);
        return true;
      },
      focus: () => textarea.current?.focus(),
    };
    steer.draft.current = handoff;
    return () => {
      if (steer.draft.current === handoff) steer.draft.current = null;
    };
  }, [
    steer,
    held,
    activeIdentityScope,
    recoveryScopeRef,
    draftRef,
    attachmentsRef,
    replaceAttachments,
    restoredAttachments,
    mergeRestoredAttachments,
    setDraft,
    showNotice,
    historyNavigation,
    textarea,
    keepSubmissionId,
  ]);
}
