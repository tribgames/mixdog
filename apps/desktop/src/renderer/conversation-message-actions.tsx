import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import type { TranscriptItem } from './desktop-types';
import { t } from './i18n';

export type RewindOptions = {
  readonly restoreFiles?: boolean;
  readonly revertChanges?: boolean;
};

export type ComposerRewindRegistration = {
  readonly sessionId: string;
  readonly rewind: (itemId: string, options?: RewindOptions) => Promise<boolean>;
};

export type UndoState = {
  readonly visible: boolean;
  readonly disabled: boolean;
  readonly busy: boolean;
  readonly reason: string;
};

export type ConversationMessageActions = {
  readonly agentMode: boolean;
  undoState(item: TranscriptItem): UndoState;
  undoToMessage(item: TranscriptItem): Promise<void>;
};

const RewindRegistrationContext = createContext<((registration: ComposerRewindRegistration) => () => void) | null>(
  null
);
const ConversationMessageActionsContext = createContext<ConversationMessageActions | null>(null);

export function useComposerRewindRegistration(
  sessionId: string,
  rewind: ComposerRewindRegistration['rewind']
): void {
  const register = useContext(RewindRegistrationContext);
  const latest = useRef(rewind);
  latest.current = rewind;
  useEffect(() => {
    if (!register || !sessionId) return undefined;
    return register({
      sessionId,
      rewind: (itemId, options) => latest.current(itemId, options),
    });
  }, [register, sessionId]);
}

export function useConversationMessageActions(): ConversationMessageActions | null {
  return useContext(ConversationMessageActionsContext);
}

function canUndo(item: TranscriptItem): boolean {
  return (
    item.kind === 'user' &&
    item.id != null &&
    String(item.id) !== '' &&
    item.archived !== true &&
    item.pending !== true &&
    !item.steered &&
    !item.steer &&
    item.fromQueue !== true &&
    !item.room &&
    !item.fromAgent
  );
}

export function ConversationMessageActionsProvider({
  sessionId,
  busy,
  transitioning,
  readOnly,
  agentMode = false,
  children,
}: {
  sessionId: string;
  busy: boolean;
  transitioning: boolean;
  readOnly: boolean;
  agentMode?: boolean;
  children: ReactNode;
}) {
  const [registration, setRegistration] = useState<ComposerRewindRegistration | null>(null);
  const [undoBusy, setUndoBusy] = useState(false);
  const register = useCallback((next: ComposerRewindRegistration) => {
    setRegistration(next);
    return () => setRegistration((current) => (current === next ? null : current));
  }, []);
  const registered = registration?.sessionId === sessionId ? registration : null;
  const undoState = useCallback(
    (item: TranscriptItem): UndoState => {
      const reason = t('Undo to this point');
      return {
        visible: canUndo(item),
        disabled: busy || transitioning || readOnly || undoBusy || !registered,
        busy: undoBusy,
        reason,
      };
    },
    [busy, readOnly, registered, transitioning, undoBusy]
  );
  const undoToMessage = useCallback(
    async (item: TranscriptItem) => {
      const state = undoState(item);
      const itemId = item.id;
      if (!state.visible || state.disabled || !registered || itemId == null) return;
      setUndoBusy(true);
      try {
        await registered.rewind(String(itemId), { revertChanges: true });
      } finally {
        setUndoBusy(false);
      }
    },
    [registered, undoState]
  );
  const value = useMemo<ConversationMessageActions>(
    () => ({ agentMode, undoState, undoToMessage }),
    [agentMode, undoState, undoToMessage]
  );
  return (
    <RewindRegistrationContext.Provider value={register}>
      <ConversationMessageActionsContext.Provider value={value}>{children}</ConversationMessageActionsContext.Provider>
    </RewindRegistrationContext.Provider>
  );
}
