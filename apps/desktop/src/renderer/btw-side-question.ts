// /btw side question: one transient card per session surface. The state flow
// lives here, free of React, so the Composer only subscribes and paints.
// Nothing is written to the transcript.
/** An exchange the card already holds an answer to. */
export type BtwTurn = { question: string; quote?: string; text: string };

export type BtwCardState = {
  question: string;
  status: 'pending' | 'answered' | 'failed';
  text: string;
  error: string;
  /** The passage of the conversation the question is about. */
  quote?: string;
  /** The exchanges before this one, oldest first. */
  earlier?: BtwTurn[];
};

const asQuote = (passage: string): string =>
  passage
    .split('\n')
    .map((line) => `> ${line}`)
    .join('\n');

/** The question as the runtime is asked it. Each ask is a fresh fork of the conversation, so the passage it is about
 *  and the side chat so far go with it. */
export function sideQuestionText(question: string, quote = '', earlier: readonly BtwTurn[] = []): string {
  const passage = quote ? `About this passage of the conversation:\n${asQuote(quote)}` : '';
  if (!earlier.length) return [passage, question].filter(Boolean).join('\n\n');
  const said = earlier.map((turn) =>
    [turn.quote ? asQuote(turn.quote) : '', `Q: ${turn.question}`, `A: ${turn.text}`].filter(Boolean).join('\n')
  );
  return [`This side chat so far:\n${said.join('\n\n')}`, passage, `Follow-up question: ${question}`]
    .filter(Boolean)
    .join('\n\n');
}

export type BtwInvoke = (request: {
  capability: 'askSide' | 'cancelSide';
  sessionId: string;
  args?: unknown[];
}) => Promise<unknown>;

// The runtime replies like every capability ({ value }); a bare { text } is
// read the same way.
export function answerText(result: unknown): string {
  const record = (result ?? {}) as { text?: unknown; value?: { text?: unknown } };
  const text = record.value?.text ?? record.text;
  return typeof text === 'string' ? text : '';
}

/** The card with the follow-up begun under it, as it goes to another window. */
export type SideChatHandover = { card: BtwCardState; reply: string };

export function createBtwController(invoke: BtwInvoke, onChange: (state: BtwCardState | null) => void) {
  let state: BtwCardState | null = null;
  let ticket = 0;
  let reply = '';
  let pendingSession = '';
  const publish = (next: BtwCardState | null) => {
    state = next;
    onChange(next);
  };
  const cancelPending = async (): Promise<void> => {
    ticket += 1;
    if (state?.status !== 'pending' || !pendingSession) return;
    const session = pendingSession;
    pendingSession = '';
    // The late result is dropped by the ticket; a failed cancel changes nothing here.
    await Promise.resolve(invoke({ capability: 'cancelSide', sessionId: session })).catch(() => undefined);
  };
  const send = (sessionId: string, question: string, quote: string, earlier: BtwTurn[]) => {
    void cancelPending();
    const mine = ticket;
    pendingSession = sessionId;
    reply = '';
    const turn = { question, ...(quote ? { quote } : {}), ...(earlier.length ? { earlier } : {}) };
    publish({ ...turn, status: 'pending', text: '', error: '' });
    const args = [sideQuestionText(question, quote, earlier)];
    return Promise.resolve(invoke({ capability: 'askSide', sessionId, args })).then(
      (result) => {
        if (mine === ticket) publish({ ...turn, status: 'answered', text: answerText(result), error: '' });
      },
      (error: unknown) => {
        if (mine !== ticket) return;
        const message = error instanceof Error ? error.message : String(error);
        publish({ ...turn, status: 'failed', text: '', error: message });
      }
    );
  };
  /** Starts a side chat; an open one is replaced. */
  const ask = (sessionId: string, question: string, quote = '') => send(sessionId, question, quote, []);
  return {
    ask,
    /** Asks on in the open side chat, once its last question is answered. */
    followUp: (sessionId: string, question: string) => {
      if (state?.status !== 'answered') return Promise.resolve();
      const { question: asked, quote, text, earlier = [] } = state;
      return send(sessionId, question, '', [...earlier, { question: asked, ...(quote ? { quote } : {}), text }]);
    },
    /** Re-sends the open card's question. */
    retry: (sessionId: string) =>
      state ? send(sessionId, state.question, state.quote ?? '', state.earlier ?? []) : Promise.resolve(),
    /** Close or cancel: cancels a pending ask, drops any late result. */
    close: () => {
      void cancelPending();
      reply = '';
      if (state) publish(null);
    },
    reply: () => reply,
    setReply: (text: string) => {
      reply = text;
    },
    /** The card for the window the conversation moves to. A question still out is asked again there: it ends here first,
     *  since the core ends it by its session. */
    leave: async (): Promise<SideChatHandover | null> => {
      const left = state && { card: state, reply };
      await cancelPending();
      return left;
    },
    arrive: (sessionId: string, { card, reply: begun }: SideChatHandover) => {
      if (card.status === 'pending') return send(sessionId, card.question, card.quote ?? '', card.earlier ?? []);
      reply = begun;
      publish(card);
      return Promise.resolve();
    },
    current: () => state,
  };
}

type BtwController = ReturnType<typeof createBtwController>;
const shown = new Map<string, BtwController>();
const arrivals = new Map<string, SideChatHandover>();

/** The session's side chat is this controller's until the returned call. */
export function showSideChat(sessionId: string, controller: BtwController): () => void {
  shown.set(sessionId, controller);
  const arrival = arrivals.get(sessionId);
  arrivals.delete(sessionId);
  if (arrival) void controller.arrive(sessionId, arrival);
  return () => {
    if (shown.get(sessionId) === controller) shown.delete(sessionId);
  };
}

export async function leaveSideChat(sessionId: string): Promise<SideChatHandover | null> {
  const waiting = arrivals.get(sessionId);
  arrivals.delete(sessionId);
  return waiting ?? (await shown.get(sessionId)?.leave()) ?? null;
}

export function arriveSideChat(sessionId: string, handover: SideChatHandover | null): void {
  const controller = shown.get(sessionId);
  if (!handover) arrivals.delete(sessionId);
  else if (controller) void controller.arrive(sessionId, handover);
  else arrivals.set(sessionId, handover);
}
