import { type Dispatch, type SetStateAction, useCallback, useEffect, useLayoutEffect } from 'react';
import type React from 'react';
import type { ComposerAttachment } from './composer-support';
import {
  composerAttachmentsCarryOver,
  composerDraftAfterScopeChange,
  composerScopeOpensFreshDraft,
  dropComposerDraft,
  persistComposerDrafts,
  stashComposerAttachments,
  stashComposerDraft,
  stashedComposerDraft,
  subscribeLateDrafts,
  takeDraftPromotion,
  takeStashedComposerAttachments,
} from './composer-draft';
import { leavePromptHistory } from './use-composer-history';
import type { ComposerImeNewline } from './use-composer-ime';
import { useUnsentInput } from './use-unsent-input';

export function liveDraftText(
  textarea: { current: HTMLTextAreaElement | null },
  draftRef: { current: string }
): string {
  const element = textarea.current;
  return document.activeElement === element && element ? element.value : draftRef.current;
}

/** Identity-scope transition: park the text of the pane being left, then open
 *  the incoming one with what it parked, or, when the draft left became this
 *  session, with the text it holds. Every transient surface (palettes,
 *  selector, notice, drag) resets with it. Returns whether the draft left
 *  became the incoming session. */
export function switchComposerIdentity({
  identityScope,
  previousScope,
  textarea,
  draftRef,
  composingRef,
  suppressImeLineBreakRef,
  imeNewlineRef,
  historyNavigation,
  attachmentsRef,
  resetAttachments,
  replaceAttachments,
  palettes,
  selector,
  setDraft,
  clearNotice,
  setComposerFocused,
  setDraggingFiles,
}: {
  identityScope: string;
  previousScope: string;
  textarea: { current: HTMLTextAreaElement | null };
  draftRef: { current: string };
  composingRef: { current: boolean };
  suppressImeLineBreakRef: { current: boolean };
  imeNewlineRef: { current: ComposerImeNewline };
  historyNavigation: { current: { index: number; seed: string } };
  attachmentsRef: { current: ComposerAttachment[] };
  resetAttachments(): void;
  replaceAttachments(attachments: ComposerAttachment[]): void;
  palettes: { reset(): void; invalidateSearch(): void };
  selector: { reset(): void };
  setDraft: Dispatch<SetStateAction<string>>;
  clearNotice(): void;
  setComposerFocused(focused: boolean): void;
  setDraggingFiles(dragging: boolean): void;
}): boolean {
  // Park the text the user typed in the tab being left, so returning to
  // that tab hands it back instead of opening empty. A draft that became
  // this session is never shown again: nothing is parked under it.
  const promotingDraft = takeDraftPromotion(previousScope, identityScope);
  if (promotingDraft) {
    dropComposerDraft(previousScope);
  } else {
    stashComposerDraft(previousScope, liveDraftText(textarea, draftRef));
  }
  const typingElement = textarea.current;
  const typingLive = document.activeElement === typingElement;
  // A fresh New Task pane is the exception: it ALWAYS opens clean.
  const freshDraft = composerScopeOpensFreshDraft(identityScope);
  const parkedAttachments = takeStashedComposerAttachments(identityScope);
  if (composerAttachmentsCarryOver({ freshDraft, promotingDraft, parkedCount: parkedAttachments.length })) {
    stashComposerAttachments(previousScope, []);
  } else {
    stashComposerAttachments(previousScope, attachmentsRef.current);
    resetAttachments();
    replaceAttachments(parkedAttachments);
  }
  composingRef.current = false;
  suppressImeLineBreakRef.current = false;
  imeNewlineRef.current = { pending: null, done: false };
  palettes.invalidateSearch();
  setDraft((current) => {
    const next = composerDraftAfterScopeChange({
      currentDraft: current,
      liveDomDraft: typingElement?.value ?? current,
      typingLive,
      stashedDraft: stashedComposerDraft(identityScope),
      sameConversation: promotingDraft,
    });
    draftRef.current = next;
    return next;
  });
  clearNotice();
  // The same field can stay focused across the switch (a draft's first send), and no new focus event follows.
  setComposerFocused(typingLive);
  palettes.reset();
  setDraggingFiles(false);
  selector.reset();
  leavePromptHistory(historyNavigation, attachmentsRef.current);
  return promotingDraft;
}

/** An empty composer shows the draft of its own conversation that reached storage after it opened. */
export function useLateDraft(
  identityScope: string,
  textarea: React.RefObject<HTMLTextAreaElement | null>,
  draftRef: React.RefObject<string>,
  setDraft: (draft: string) => void
) {
  useLayoutEffect(
    () =>
      subscribeLateDrafts((scope, text) => {
        if (scope !== identityScope || liveDraftText(textarea, draftRef)) return;
        draftRef.current = text;
        setDraft(text);
      }),
    [identityScope, textarea, draftRef, setDraft]
  );
}

// The document listener can survive many composer renders. Keep its
// lexical environment separate from submit and the rest of the pane.
export function usePersistDraftOnHide(
  identityScope: string,
  textarea: React.RefObject<HTMLTextAreaElement | null>,
  draftRef: React.RefObject<string>
) {
  const store = useCallback(() => {
    stashComposerDraft(identityScope, liveDraftText(textarea, draftRef));
    return persistComposerDrafts();
  }, [identityScope, textarea, draftRef]);
  useUnsentInput(() => !store());
  useEffect(() => {
    const save = (event: Event): void => {
      if (event.type === 'visibilitychange' && document.visibilityState !== 'hidden') return;
      store();
    };
    document.addEventListener('visibilitychange', save);
    window.addEventListener('pagehide', save);
    return () => {
      document.removeEventListener('visibilitychange', save);
      window.removeEventListener('pagehide', save);
    };
  }, [store]);
}
