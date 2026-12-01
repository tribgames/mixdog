import { useCallback, useEffect, useRef, useState, useSyncExternalStore, type RefObject } from 'react';
import type { TranscriptItem } from './desktop-types';
import { getComposerPredictions, subscribeComposerPredictions } from './composer-prediction-preference';
import { resolveUiLanguage } from './i18n';
import { isComposerComposing } from './use-composer-ime';
import { newBrowserId } from './remote-browser-identity';

export type ComposerPredictionTurn = { id: string; successful: boolean };

/** The newest terminal turn only; a newer user prompt makes even a successful predecessor ineligible. */
export function composerPredictionTurn(items: readonly TranscriptItem[]): ComposerPredictionTurn | null {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (item.kind === 'user' && !item.steered) return null;
    if (item.kind !== 'turndone') continue;
    if (typeof item.turnId !== 'string' || !item.turnId) return null;
    return {
      id: item.turnId,
      successful: item.status === 'done' && typeof item.finalAssistantId === 'string' && Boolean(item.finalAssistantId),
    };
  }
  return null;
}

type PredictionReply = { threadId: string; afterTurnId: string; predictionId: string; text: string | null };
type Request = { identity: string; sessionId: string; turnId: string; id: string; pending: boolean };

// Replaying a turn after reconnect, or moving it between panes, must not
// regenerate a suggestion the user already discarded. Keep only each recent
// session's latest attempt; older turns also fail the server's freshness check.
const attemptedTurns = new Map<string, string>();

/** Owns a suggestion's request and lifetime. The actual draft is changed only by the caller accepting `take()`. */
export function useComposerPrediction({
  identityScope,
  sessionId = '',
  turn,
  busy,
  eligible,
  textarea,
  draftRef,
}: {
  identityScope: string;
  sessionId?: string;
  turn: ComposerPredictionTurn | null;
  busy: boolean;
  eligible: boolean;
  textarea: RefObject<HTMLTextAreaElement | null>;
  draftRef: RefObject<string>;
}) {
  const enabled = useSyncExternalStore(subscribeComposerPredictions, getComposerPredictions, () => false);
  const turnId = turn?.id ?? '';
  const successful = turn?.successful === true;
  const [suggestion, setSuggestion] = useState<{ request: Request; text: string } | null>(null);
  const request = useRef<Request | null>(null);
  // A loaded transcript is a baseline, never a completion event. Only a turn
  // observed running in this active composer can arm its next completion.
  const observed = useRef({
    identity: identityScope,
    sessionId,
    busy: false,
    armed: false,
    previousTurn: turnId,
  });
  const current = useRef({ identityScope, sessionId, turnId, busy, eligible, enabled });
  current.current = { identityScope, sessionId, turnId, busy, eligible, enabled };

  const cancel = useCallback(() => {
    const pending = request.current;
    request.current = null;
    if (pending?.pending) {
      // Cancellation is a real RPC: merely dropping the late reply would keep
      // the Maintainer generating after the user has started typing.
      void window.mixdogDesktop
        .invokeCapability({
          capability: 'cancelNextMessagePrediction',
          sessionId: pending.sessionId,
          args: [pending.id],
        })
        .catch(() => undefined);
    }
    setSuggestion(null);
  }, []);

  const dismiss = useCallback(() => {
    observed.current.armed = false;
    cancel();
  }, [cancel]);

  const stillWanted = useCallback(
    (mine: Request) => {
      const latest = current.current;
      const element = textarea.current;
      return (
        request.current === mine &&
        latest.identityScope === mine.identity &&
        latest.sessionId === mine.sessionId &&
        latest.turnId === mine.turnId &&
        latest.enabled &&
        getComposerPredictions() &&
        latest.eligible &&
        !latest.busy &&
        draftRef.current === '' &&
        Boolean(element && element.value === '' && !isComposerComposing(element))
      );
    },
    [textarea, draftRef]
  );

  useEffect(() => {
    const watching = observed.current;
    const changed = watching.identity !== identityScope || watching.sessionId !== sessionId;
    if (changed) {
      cancel();
      observed.current = {
        identity: identityScope,
        sessionId,
        busy,
        armed: enabled && eligible && busy,
        previousTurn: turnId,
      };
      return;
    }
    if (!enabled || !eligible || !sessionId) {
      watching.armed = false;
      watching.busy = busy;
      cancel();
      return;
    }
    if (busy) {
      if (!watching.busy || !watching.armed) {
        watching.armed = true;
        watching.previousTurn = turnId;
      }
      watching.busy = true;
      cancel();
      return;
    }
    watching.busy = false;
    if (!watching.armed || !turnId || turnId === watching.previousTurn) return;
    watching.armed = false;
    if (!successful) return;
    cancel();
    const element = textarea.current;
    // A restore can update the draft ref earlier in this commit, before its
    // state reaches the textarea. Do not start work for that transient empty field.
    if (draftRef.current !== '' || !element || element.value !== '' || isComposerComposing(element)) return;
    if (attemptedTurns.get(sessionId) === turnId) return;
    const mine: Request = {
      identity: identityScope,
      sessionId,
      turnId,
      id: newBrowserId(),
      pending: true,
    };
    request.current = mine;
    attemptedTurns.delete(sessionId);
    attemptedTurns.set(sessionId, turnId);
    if (attemptedTurns.size > 64) attemptedTurns.delete(attemptedTurns.keys().next().value as string);
    void window.mixdogDesktop
      .invokeCapability<PredictionReply>({
        capability: 'predictNextMessage',
        sessionId,
        args: [turnId, mine.id, resolveUiLanguage()],
      })
      .then((result) => {
        mine.pending = false;
        const value = result.value;
        if (
          !stillWanted(mine) ||
          value?.threadId !== sessionId ||
          value.afterTurnId !== mine.turnId ||
          value.predictionId !== mine.id ||
          typeof value.text !== 'string' ||
          !value.text.trim()
        )
          return;
        setSuggestion({ request: mine, text: value.text });
      })
      .catch(() => {
        // Suggestions are optional; a missing Maintainer or unavailable provider
        // leaves the ordinary composer ready for the user's own message.
        mine.pending = false;
      });
  }, [identityScope, sessionId, turnId, successful, busy, eligible, enabled, cancel, stillWanted, textarea, draftRef]);

  useEffect(
    () => () => {
      observed.current.armed = false;
      cancel();
    },
    [cancel]
  );

  const text = suggestion && stillWanted(suggestion.request) ? suggestion.text : '';
  const take = (): string | null => {
    if (!suggestion || !stillWanted(suggestion.request)) return null;
    const accepted = suggestion.text;
    dismiss();
    return accepted;
  };
  return { text, dismiss, take };
}
