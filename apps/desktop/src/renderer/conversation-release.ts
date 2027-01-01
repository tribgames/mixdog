import { createContext, useContext, useEffect, useLayoutEffect, useRef } from 'react';

export interface ConversationReleaseGate {
  /** The conversation's reader follows its end, where a conversation entered anew puts it. */
  readerAtEnd: boolean;
  /** Registers a part's answer to "do you hold anything unfinished?"; returns its removal. `card`: a card that waits for
   *  the user, on which something was begun. */
  hold(unfinished: () => boolean, card: boolean): () => void;
  /** No registered part holds anything unfinished. */
  mayRelease(): boolean;
  /** Something was begun on a card: only its mounted conversation has it. */
  mustStay(): boolean;
  /** A part's state moved: whoever waits on the gate asks again. */
  changed(): void;
  subscribe(listener: () => void): () => void;
}

export function createConversationReleaseGate(): ConversationReleaseGate {
  const holds = new Map<() => boolean, boolean>();
  const listeners = new Set<() => void>();
  const gate: ConversationReleaseGate = {
    readerAtEnd: false,
    hold(unfinished, card) {
      holds.set(unfinished, card);
      return () => {
        holds.delete(unfinished);
        gate.changed();
      };
    },
    mayRelease() {
      for (const unfinished of holds.keys()) if (unfinished()) return false;
      return true;
    },
    mustStay() {
      for (const [unfinished, card] of holds) if (card && unfinished()) return true;
      return false;
    },
    changed() {
      for (const listener of [...listeners]) listener();
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
  return gate;
}

export const ConversationReleaseContext = createContext<ConversationReleaseGate | null>(null);

/** Answers for this part of the conversation: `unfinished` is read when the
 *  pane asks (refs included), and every commit of the caller re-asks. */
export function useConversationReleaseHold(unfinished: () => boolean, card = false): void {
  const gate = useContext(ConversationReleaseContext);
  const latest = useRef(unfinished);
  latest.current = unfinished;
  useLayoutEffect(() => gate?.hold(() => latest.current(), card), [gate, card]);
  useEffect(() => {
    gate?.changed();
  });
}

/** Tells the pane whether the conversation's reader follows its end. */
export function useConversationReaderAtEnd(following: boolean): void {
  const gate = useContext(ConversationReleaseContext);
  useLayoutEffect(() => {
    if (gate) gate.readerAtEnd = following;
  }, [gate, following]);
}
