import {
  createElement,
  Fragment,
  type ReactNode,
  useCallback,
  useContext,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { type ConversationView, paneShellOutput, usePaneSpinner } from './desktop-snapshot-store';
import { effortAutoKey } from './route-auto-effort';
import { greetingSuggestions } from '../shared/greeting-suggestions';
import { stripAgentMessageEnvelope } from '../shared/core-src/runtime/shared/agent-message-envelope.mjs';
import {
  MIXY_AGENT_ID,
  agentIdOfHomeSession,
} from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import { roomIdOfSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-room.mjs';
import {
  agentChatPlace,
  agentTypingLead,
  chatRoutineOf,
  chatRoutineTriggerOf,
  isLegacyRoutineResult,
  isRoomTypingItem,
  roomPassIsQuiet,
  roomQuestionSeatsAt,
  routineGroupOf,
  routineReplyIsQuiet,
  taskReportHidden,
  taskWaitEndedAt,
  taskWaitPromptAt,
} from './agent-chat-place';
import {
  AgentBotFolded,
  AgentChatRow,
  AgentRoutineBody,
  AgentRoutineCard,
  AgentRoutineTrigger,
  AgentTypingRow,
} from './agent-chat-row';
import {
  AgentHandoffBlock,
  HandoffQuestionsContext,
  RoomHandoffQuestions,
  TaskWaitStateContext,
} from './agent-task-line';
import { useSessionsNeedingUser } from './session-attention-index';
import { askUserCardKey, questionCardCallId, splitAskUser } from './ask-user-record';
import {
  BrowserPeekLine,
  SavedSignInLines,
  browserOpenedPage,
  lastBrowserRoundOfTurn,
  savedSignInSites,
} from './browser-peek-line';
import { TerminalPeekLines } from './terminal-peek-line';
import { useSessionTerminalRunsHold } from './terminal-run-status';
import { ChildSurfacePeekLines, childSurfacePeeksAt, useChildSurfacePeeks } from './child-surface-peeks';
import { desktopToolActivityTerminalRuns } from './transcript-tool-core';
import { announceStartedTasks, rememberStartedTasks } from './transcript-tool-model';
import { ConnectorChatCard } from './connector-card';
import { HeightSeat } from './transcript-height-motion';
import { paintsNothing } from './transcript-list-row-nodes';
import { connectorCardIds } from './connectors-model';
import { useRoomContacts } from './agent-room-parts';
import type { DesktopPromptContent, DesktopSubmitOptions } from '../shared/contract';
import type { ConversationProps } from './conversation-pane-props';
import { hostedLineNode, type TurnCardsSeat, transcriptRowNode } from './conversation-support';
import type { Snapshot, TranscriptItem } from './desktop-types';
import {
  goesOnAfter,
  type ToolActivityRow,
  type TranscriptRowModel,
  transcriptDayDividerAt,
  type TurnWorkRow,
} from './transcript-rows';
import { handoffsShownAt, silentEndsOf, wholeIndex, wholeRows } from './turn-fold';
import type { WorkingLine } from './working-line';
import { showsResponseFooter } from './transcript-row';
import type { SessionWork } from './session-work';
import type { TurnEndWork } from './transcript-status';
import {
  joinedTurnLoop,
  type LiveLoop,
  liveLoopOf,
  loopSettlementsKey,
  NO_LIVE_LOOP,
  sameLiveLoop,
  sameTurnLoop,
  type TurnLoop,
  turnLoopOf,
  waitingAtShownEnds,
} from './turn-loop';
import { ToolVisualizeCards, type TurnPreviewContext } from './transcript-visualize-card';
import { turnCardsRevealed, turnOf, turnRowsRevealOf } from './conversation-turn-index';
import { carriedLast } from './list-carry';
import { runningTurnKeyOf } from './turn-preview-model';
import { visualizeCardCalls, visualizedTargets, withWorkerOpens } from './visualize-card-model';
import { useConversationRetry } from './use-conversation-retry';

const NO_TOOL_ITEMS: readonly TranscriptItem[] = [];
const NO_ROWS: readonly TranscriptRowModel[] = [];
/** Where a transcript's last turn's end is, carried on from the list a frame made it from. */
const lastTurnEnd = carriedLast<TranscriptItem>((item) => item?.kind === 'turndone');
const NO_MEMBERS: string[] = [];

type TranscriptRowNodeOptions = Parameters<typeof transcriptRowNode>[1];

/** A value of the conversation's latest snapshot, heard by the one row that shows it alone (the working band its spinner). */
type SnapshotFeed<T> = {
  get(): T;
  set(value: T): void;
  subscribe(listener: () => void): () => void;
};

function createSnapshotFeed<T>(initial: T): SnapshotFeed<T> {
  let current = initial;
  const listeners = new Set<() => void>();
  return {
    get: () => current,
    set(value) {
      if (Object.is(current, value)) return;
      current = value;
      for (const listener of listeners) listener();
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
}

/** The working band on its session's live spinner. The spinner moves with every sample of a streaming call, and the
 *  transcript's rows are not drawn again for it: the band alone hears the lane, or the conversation's own snapshot
 *  where the session has no lane. */
function LiveThinkingRow({
  row,
  options,
  feed,
  said,
}: {
  row: TranscriptRowModel;
  options: TranscriptRowNodeOptions;
  feed: SnapshotFeed<Snapshot['spinner']>;
  /** The band stands in the header of `row`, the group its turn ends in or the line of its folded work. */
  said?: Parameters<WorkingLine>[0];
}): ReactNode {
  const shellSpinner = useSyncExternalStore(feed.subscribe, feed.get, feed.get);
  const spinner = usePaneSpinner(String(options.snapshot.sessionId || '').trim(), shellSpinner);
  const snapshot = spinner === options.snapshot.spinner ? options.snapshot : { ...options.snapshot, spinner };
  return said
    ? hostedLineNode(row as ToolActivityRow | TurnWorkRow, { ...options, snapshot }, said)
    : transcriptRowNode(row, { ...options, snapshot });
}

// A line outside any run, in the bubble column (tool-round records, cards).
function asideRow(children: ReactNode): ReactNode {
  return createElement(AgentChatRow, { place: null, member: null }, children);
}

/** A card a chat adds under a row already shown (a connect card, a member's handed-off questions): it eases in, and
 *  eases as `motionKey` changes (transcript-height-motion.tsx). */
function arrivingAside(children: ReactNode, motionKey: unknown): ReactNode {
  return createElement(HeightSeat, { motionKey, arrives: true }, asideRow(children));
}

function withHandoffLines(handoffLines: ReactNode, node: ReactNode): ReactNode {
  return handoffLines ? createElement(Fragment, null, handoffLines, node) : node;
}

/** What a room's band shows: the core's trailing typing row as supplied. A member's name, or nobody's while the
 *  supervisor chooses the next speaker (`room.speaker` empty), which keeps the band's footprint through the hand-off. The
 *  core publishes the row with the rows it goes with, so there is nothing to hold or infer here: no row, no band. */
export function roomTypingOf(
  inRoom: boolean,
  settledItems: readonly TranscriptItem[]
): { speaker: string; name: string; deciding: boolean } | null {
  const last = settledItems.at(-1);
  if (!inRoom || !isRoomTypingItem(last)) return null;
  return {
    speaker: String(last?.room?.speaker || ''),
    name: String(last?.room?.name || ''),
    deciding: last?.room?.deciding === true,
  };
}

/** The turn's visualize cards, and the targets they show (what its changed-files
 *  card then leaves out). */
function turnCards(
  rows: readonly TranscriptRowModel[],
  index: number,
  row: TranscriptRowModel,
  {
    settledItems,
    settledTurnKeys,
    disclosureScope,
    snapshotBusy,
    cardProps,
  }: {
    settledItems: TranscriptItem[];
    settledTurnKeys: string[];
    disclosureScope: string;
    snapshotBusy: boolean;
    cardProps: { compact: boolean; frame: (children: ReactNode) => ReactNode } | null;
  }
): {
  cards: ReactNode;
  visualized: readonly string[] | undefined;
  revealed: boolean;
  carries: boolean;
  previewContext: TurnPreviewContext | undefined;
} {
  // The turn's changed-files card (on its reply or error row) lists no file
  // its visualize cards showed; Undo moves onto them when none is left.
  const turn = turnOf(rows, row.turnKey);
  // Its rounds, with the cards of opens made by work they launched.
  const toolItems = turn ? withWorkerOpens(turn.toolItems(), settledItems) : NO_TOOL_ITEMS;
  const changesRef = turn?.changes;
  const visualized = turn && changesRef ? visualizedTargets(toolItems) : undefined;
  const reveal = turnRowsRevealOf(rows) ?? {
    trailingTurnRunning: snapshotBusy,
    trailingCheckpointShown: undefined,
  };
  const revealed = row._tag !== 'Thinking' && turnCardsRevealed(turn, index, reveal);
  const carries = Boolean(turn && turn.cardOwnerRow === index && (changesRef || visualizeCardCalls(toolItems).length));
  const rounds = revealed ? toolItems : NO_TOOL_ITEMS;
  // A turn that changed files gets the card too, tool rounds or not: its
  // previews (the changed files the panel can show) fill it at its end.
  const bareCard = changesRef && revealed ? NO_TOOL_ITEMS : null;
  const tools = rounds.length ? rounds : bareCard;
  const turnEnd =
    tools && turn && changesRef
      ? {
          replyText: turn.replyText,
          endTurnKey: runningTurnKeyOf(settledItems, settledTurnKeys, row.turnKey),
          endedAt: turn.endedAt,
        }
      : null;
  const previewContext: TurnPreviewContext | undefined =
    revealed && turn && changesRef
      ? {
          sessionId: disclosureScope,
          toolItems,
          replyText: turn.replyText,
        }
      : undefined;
  const cards =
    tools && (changesRef || visualizeCardCalls(tools).length)
      ? createElement(ToolVisualizeCards, {
          items: tools,
          sessionId: disclosureScope,
          rowTurnKey: row.turnKey,
          ...cardProps,
          turnChanges: changesRef,
          ...turnEnd,
        })
      : null;
  return { cards, visualized, revealed, carries, previewContext };
}

/** The hand-off lines `rows[index]` paints (turn-fold.ts handoffsShown), as one block; null when it paints none. */
function handoffBlock(rows: readonly TranscriptRowModel[], index: number): ReactNode {
  const handoffs = handoffsShownAt(rows, index);
  return handoffs.length ? createElement(AgentHandoffBlock, { handoffs }) : null;
}

function toolRoundAside(
  items: readonly TranscriptItem[],
  rows: readonly TranscriptRowModel[],
  index: number,
  {
    connectorCards,
    handoffLines,
    cardKey,
    disclosureScope,
  }: {
    connectorCards: readonly ReactNode[] | null;
    handoffLines: ReactNode;
    /** The call holding the live card (askUserCardKey); undefined: no card. */
    cardKey: string | undefined;
    disclosureScope: string;
  }
): ReactNode | undefined {
  const { asked, waiting } = splitAskUser(items, cardKey !== undefined, cardKey);
  if (asked.length || waiting) return undefined;
  const withLines = (node: ReactNode): ReactNode => withHandoffLines(handoffLines, node);
  const terminalRuns = desktopToolActivityTerminalRuns(items, disclosureScope).length;
  if (connectorCards) {
    // A round that connected an account and ran a command keeps both; the command's line, there before the card, is
    // not part of what arrives.
    return withLines(
      createElement(
        Fragment,
        null,
        arrivingAside(connectorCards, connectorCards.length),
        terminalRuns
          ? arrivingAside(createElement(TerminalPeekLines, { items, sessionId: disclosureScope }), terminalRuns)
          : null
      )
    );
  }
  const peek = lastBrowserRoundOfTurn(rows, index) ? browserOpenedPage(items) : null;
  const signedIn = savedSignInSites(items).length;
  if (!peek && !signedIn && !terminalRuns) return handoffLines;
  return withLines(
    arrivingAside(
      createElement(
        Fragment,
        null,
        signedIn ? createElement(SavedSignInLines, { items }) : null,
        peek ? createElement(BrowserPeekLine, { sessionId: disclosureScope, page: peek }) : null,
        terminalRuns ? createElement(TerminalPeekLines, { items, sessionId: disclosureScope }) : null
      ),
      `${signedIn}:${Boolean(peek)}:${terminalRuns}`
    )
  );
}

/** The row as a chat bubble draws it: no completion footer, no changed-files
 *  card (it moves below the bubble), and a greeting without its suggestions comment. */
function chatShownRow(row: TranscriptRowModel, item: TranscriptItem | undefined): TranscriptRowModel {
  if (row._tag === 'AssistantPart') {
    const greeting = item ? greetingSuggestions(item.text) : null;
    return {
      ...row,
      ...(greeting?.marked ? { item: { ...row.item, text: greeting.text } } : {}),
      turnChanges: undefined,
      completion: undefined,
    };
  }
  if (row._tag === 'Error') return { ...row, turnChanges: undefined };
  return row;
}

/** The working band of a chat: a typing bubble under its face, or nothing;
 *  the turn's hand-off lines (`block`) under it, so they stay put when the
 *  reply replaces the bubble. */
function thinkingBand(
  rows: readonly TranscriptRowModel[],
  index: number,
  {
    inRoom,
    roomTyping,
    questionCard,
    label,
    homeAgent,
    block,
  }: {
    inRoom: boolean;
    roomTyping: ReturnType<typeof roomTypingOf>;
    questionCard: ReactNode;
    label: ReturnType<typeof useRoomContacts>['label'];
    homeAgent: string;
    block: ReactNode;
  }
): ReactNode {
  const alone = block ? asideRow(block) : null;
  if (inRoom) {
    // A room's band is the core's typing row (roomTyping): a member's typing
    // bubble under its face and name, or an unnamed one while the supervisor
    // chooses; with no row it takes no room.
    if (!roomTyping || questionCard) return alone;
    const member = label(roomTyping.speaker);
    return createElement(AgentTypingRow, {
      member: roomTyping.name ? { ...member, name: roomTyping.name } : member,
      lead: true,
      deciding: roomTyping.deciding,
      after: block,
    });
  }
  // A turn waiting on the user's answer is not typing; the list gives a band with no content no room
  // (TranscriptList.tsx). A band whose reply stands is no row at all (agentReplyStands).
  if (questionCard) return alone;
  return createElement(AgentTypingRow, {
    member: label(homeAgent),
    lead: agentTypingLead(rows, index, ''),
    after: block,
  });
}

/** The content of a chat bubble:a routine card, another bot's words, or the row itself. */
function chatRowBody({
  routine,
  runs,
  botMessage,
  item,
  disclosureScope,
  plain,
}: {
  routine: boolean;
  runs: TranscriptItem[];
  botMessage: TranscriptItem | undefined;
  item: TranscriptItem | undefined;
  disclosureScope: string;
  plain: () => ReactNode;
}): ReactNode {
  if (routine) return createElement(AgentRoutineCard, { runs, sessionId: disclosureScope });
  if (botMessage) return createElement(AgentBotFolded, { text: stripAgentMessageEnvelope(botMessage.text) });
  if (item && isLegacyRoutineResult(item)) return createElement(AgentRoutineBody, { item });
  return plain();
}

/** A turn's replies up to `rows[index]` as their bubbles show them (chatShownRow): a greeting without its suggestions
 *  comment. */
function shownReplies(rows: readonly TranscriptRowModel[], index: number): string {
  const turnKey = rows[index]?.turnKey;
  const parts: string[] = [];
  for (let at = 0; at <= index; at += 1) {
    const row = rows[at] as TranscriptRowModel;
    if (row._tag === 'AssistantPart' && row.turnKey === turnKey && row.item.kind === 'assistant') {
      parts.push(greetingSuggestions(row.item.text).text);
    }
  }
  return parts.filter(Boolean).join('\n\n');
}

/** What a bot bubble's Copy response writes, as the coding transcript's response footer does: a reply that ends its
 *  turn, the turn's replies (their markdown source as stored, less what the bubbles leave out); a room member's words or
 *  an old routine result bubble, its own. Empty for any other bubble. */
function chatCopyText(rows: readonly TranscriptRowModel[], index: number, card: boolean): string {
  const row = rows[index];
  if (card || row?._tag !== 'AssistantPart') return '';
  const item = row.item;
  if (item.kind === 'assistant') {
    if (!showsResponseFooter(item, row.completion)) return '';
    if (row.copyText === undefined) return greetingSuggestions(item.text).text;
    return greetingSuggestions(row.copyText).marked ? shownReplies(rows, index) : row.copyText;
  }
  if ((item.kind === 'notice' && item.room?.kind === 'speech') || isLegacyRoutineResult(item))
    return String(item.text || '').trim();
  return '';
}

/** Renders one transcript row with the pane's retry and disclosure scope. */
export function useConversationRowRenderer({
  snapshot,
  sessionWork,
  controlsBusy,
  disclosureScope,
  readOnly,
  transitioning,
  renderAssistantRow,
  onOpenSettings,
  settledItems,
  settledTurnKeys,
  liveItems = settledItems,
  turnSettled = false,
  rows: shownRows = NO_ROWS,
  optimisticActivityStartedAt,
  submit,
  resumeTurn,
  questionCard,
  agentMode = false,
  historyStart = false,
}: {
  /** Agent mode frames each row as a chat line (agent-chat-row.tsx). */
  agentMode?: boolean;
  /** The rows begin with the conversation's first message: no older history is left to load above them. */
  historyStart?: boolean;
  snapshot: ConversationView;
  sessionWork?: SessionWork;
  /** The live lane's busy, when the rows show another lane (held over the page's return): the rows' controls read it. */
  controlsBusy?: boolean;
  disclosureScope: string;
  readOnly: boolean;
  transitioning: boolean;
  renderAssistantRow: ConversationProps['renderAssistantRow'];
  onOpenSettings: ConversationProps['onOpenSettings'];
  /** The rows shown (a history window's while the reader is in one), and their own turn keys: a row's retry, turn
   *  record and end are read from them. */
  settledItems: TranscriptItem[];
  settledTurnKeys: string[];
  /** The live rows, when the rows shown are a history window: the latest completion, the pending question's call and
   *  a room's typing row are among them. */
  liveItems?: TranscriptItem[];
  /** The last turn's end is shown and no other turn has begun: the core tells the session idle after it. */
  turnSettled?: boolean;
  /** The rows shown: a turn that left none among them has what still runs behind it named at the end before. */
  rows?: readonly TranscriptRowModel[];
  optimisticActivityStartedAt: number;
  submit: (content: DesktopPromptContent, options?: DesktopSubmitOptions) => Promise<unknown>;
  resumeTurn: (turnKey: string) => Promise<boolean | undefined>;
  /** The pending ask_user card; it renders in place of its tool call. */
  questionCard: ReactNode;
}) {
  const { retryTurn } = useConversationRetry(settledItems, settledTurnKeys, submit, resumeTurn);
  // Before the rows render, whichever of them the list mounts: a `task` call's row names its task as the call that started
  // it did.
  useMemo(() => rememberStartedTasks(disclosureScope, settledItems), [disclosureScope, settledItems]);
  useLayoutEffect(announceStartedTasks);
  const latestCompletion = liveItems[lastTurnEnd(liveItems)];
  const snapshotBusy = Boolean(snapshot.busy);
  const snapshotSessionId = String(snapshot.sessionId || '').trim();
  const retryDisabled = (controlsBusy ?? snapshotBusy) || transitioning;
  const { label } = useRoomContacts(agentMode);
  // Sessions waiting for the user now: a wait report shows only for them.
  const waiting = useSessionsNeedingUser();
  // The one call the live card sits at; every placement decision shares it.
  const cardKey = questionCard
    ? askUserCardKey(liveItems, questionCardCallId(questionCard, String(snapshot.toolApproval?.toolCallId ?? '')))
    : undefined;
  const homeAgent = agentIdOfHomeSession(disclosureScope) || MIXY_AGENT_ID;
  // A room's members type through its own typing rows.
  const inRoom = Boolean(roomIdOfSession(disclosureScope));
  const roomTyping = useMemo(() => roomTypingOf(inRoom, liveItems), [inRoom, liveItems]);
  // A room's members whose handed-off sessions ask the user something now.
  const handoffQuestions = useContext(HandoffQuestionsContext);
  const asking = useMemo(
    () =>
      inRoom && handoffQuestions
        ? [...new Set(handoffQuestions.questions.map((question) => String(question.roomMember || '')))].filter(Boolean)
        : NO_MEMBERS,
    [inRoom, handoffQuestions]
  );
  // The lines child sessions' surfaces (a sub-agent's, a task session's, a
  // room member's browser or terminal) leave in this owner conversation.
  const childPeeks = useChildSurfacePeeks(disclosureScope);
  useSessionTerminalRunsHold(disclosureScope);

  const liveActive =
    !agentMode &&
    (snapshotBusy ||
      Boolean(snapshot.commandBusy) ||
      Boolean(snapshot.spinner) ||
      Boolean(snapshot.commandStatus) ||
      Boolean(snapshot.thinking) ||
      optimisticActivityStartedAt > 0);
  const liveCommandBusy = liveActive && Boolean(snapshot.commandBusy);
  const liveCommandStatus = liveActive ? snapshot.commandStatus : undefined;
  const liveThinking = liveActive ? snapshot.thinking : undefined;
  const liveHasApproval = liveActive && Boolean(snapshot.toolApproval);
  const liveEffort = liveActive
    ? `${snapshot.turnEffort ?? ''}|${snapshot.effort ?? ''}|${effortAutoKey(snapshot.effortAuto)}|${snapshot.provider ?? ''}|${snapshot.model ?? ''}`
    : '';
  const [spinnerFeed] = useState(() => createSnapshotFeed(snapshot.spinner));
  useLayoutEffect(() => spinnerFeed.set(snapshot.spinner), [spinnerFeed, snapshot.spinner]);
  const liveOutput = useMemo(() => paneShellOutput(snapshotSessionId), [snapshotSessionId]);
  const roomTypingKey = roomTyping ? `${roomTyping.speaker}\0${roomTyping.name}\0${roomTyping.deciding ? 1 : 0}` : '';
  const askingKey = asking.length ? asking.join('\0') : '';
  const roomLabel = agentMode ? label : null;

  // The loops of the rows shown; the live rows' own where both hold an end. Kept while unchanged: a streamed frame
  // gives new rows, and every footer hears this.
  const turnRuns = snapshotBusy && !turnSettled;
  const running = turnRuns || optimisticActivityStartedAt > 0;
  const liveLoopRef = useRef<LiveLoop>(NO_LIVE_LOOP);
  const { runningStartedAt, open } = liveLoopOf(snapshot, running);
  // The end the open loop waits at is marked here whatever its counts: its footer hears them (useTurnEndWaiting).
  const nextLiveLoop: LiveLoop = { runningStartedAt, open: open && { ...open, agents: 1, shells: 0 } };
  if (!sameLiveLoop(liveLoopRef.current, nextLiveLoop)) liveLoopRef.current = nextLiveLoop;
  const liveLoop = liveLoopRef.current;
  // `read`: the loops as read last, compared first by the list they were read from; `shown`: the value that says the same.
  const turnLoopRef = useRef<{ shown: TurnLoop; read: TurnLoop } | null>(null);
  const silentEnds = silentEndsOf(shownRows);
  const turnLoop = useMemo(() => {
    const live = turnLoopOf(liveItems, liveLoop);
    const loops = settledItems === liveItems ? live : joinedTurnLoop(turnLoopOf(settledItems, liveLoop), live);
    const read = waitingAtShownEnds(loops, silentEnds);
    const held = turnLoopRef.current;
    const shown = held && sameTurnLoop(held.read, read) ? held.shown : read;
    turnLoopRef.current = { shown, read };
    return shown;
  }, [settledItems, liveItems, liveLoop, silentEnds]);
  const latestEnd = turnRuns ? undefined : (silentEnds.get(String(latestCompletion?.id)) ?? latestCompletion);
  const turnEndWork = useMemo<TurnEndWork | null>(
    () => (sessionWork ? { ...sessionWork, latest: latestEnd } : null),
    [sessionWork, latestEnd]
  );
  // The loop settlements a reply is dated by (replyEndedAt): the day dividers are drawn again when one comes, and not
  // as a loop's waiting counts change.
  const loopSettledKey = useMemo(() => loopSettlementsKey(turnLoop), [turnLoop]);

  const latestRef = useRef({
    snapshot,
    settledItems,
    settledTurnKeys,
    liveItems,
    retryTurn,
    onOpenSettings,
    label,
    roomTyping,
    asking,
    turnLoop,
  });
  latestRef.current = {
    snapshot,
    settledItems,
    settledTurnKeys,
    liveItems,
    retryTurn,
    onOpenSettings,
    label,
    roomTyping,
    asking,
    turnLoop,
  };

  const stableRetryTurn = useCallback((turnKey: string) => {
    void latestRef.current.retryTurn(turnKey);
  }, []);
  const stableOnOpenSettings = useCallback<ConversationProps['onOpenSettings']>((section) => {
    latestRef.current.onOpenSettings(section);
  }, []);

  // Per list of rows: the key of its last row that paints, but the working band and a turn's gap.
  const tails = new WeakMap<readonly TranscriptRowModel[], string | undefined>();
  // Agent mode: a turn's visualize opens leave one card, a tile per tab, under
  // its last row, once the turn ends (transcript-visualize-card.tsx), above the turn's
  // changed-files line when the row has one.
  // biome-ignore lint/correctness/useExhaustiveDependencies: narrow snapshot/room keys intentionally keep renderTranscriptRow stable across unrelated Conversation updates
  const renderTranscriptRow = useCallback(
    (row: TranscriptRowModel, index = 0, rows: readonly TranscriptRowModel[] = [row]): ReactNode => {
      const {
        snapshot: currentSnapshot,
        settledItems: currentSettledItems,
        settledTurnKeys: currentSettledTurnKeys,
        liveItems: currentLiveItems,
        label: currentLabel,
        roomTyping: currentRoomTyping,
        asking: currentAsking,
      } = latestRef.current;
      // What a row shows of its turn is read from all the turn's rows, folded or not.
      const whole = wholeRows(rows);
      const placeOf = (at: number): number => wholeIndex(rows, at);
      // Only the last row that paints reveals its text paced (conversation-support.tsx); worked out below, once per list.
      let tailKey: string | undefined;
      const rowNode = (targetRow: TranscriptRowModel, seat?: TurnCardsSeat, dayDividerAt?: number): ReactNode => {
        const options: TranscriptRowNodeOptions = {
          dayDividerAt,
          tail: (targetRow._tag === 'BandRest' ? targetRow.under : targetRow.key) === tailKey,
          turnCards: seat,
          quietTools: agentMode,
          disclosureScope,
          optimisticActivityStartedAt,
          readOnly,
          renderAssistantRow,
          retryDisabled,
          settledItems: currentSettledItems,
          settledTurnKeys: currentSettledTurnKeys,
          liveItems: currentLiveItems,
          snapshot: currentSnapshot,
          liveOutput,
          onRetryTurn: stableRetryTurn,
          onOpenSettings: stableOnOpenSettings,
          questionCard,
        };
        if ((targetRow._tag === 'ToolActivity' || targetRow._tag === 'TurnWork') && targetRow.line !== undefined) {
          options.line = targetRow.line
            ? (said) => createElement(LiveThinkingRow, { row: targetRow, options, feed: spinnerFeed, said })
            : null;
        } else if (targetRow._tag === 'ToolActivity' && targetRow === row) {
          options.goesOn = goesOnAfter(whole, placeOf(index));
        }
        return targetRow._tag === 'Thinking' && !targetRow.hosted
          ? createElement(LiveThinkingRow, { row: targetRow, options, feed: spinnerFeed })
          : transcriptRowNode(targetRow, options);
      };
      const renderRow = (
        targetRow: TranscriptRowModel,
        targetIndex: number,
        targetRows: readonly TranscriptRowModel[],
        /** The turn's visualize cards: placed above its changed-files line. */
        seat: TurnCardsSeat
      ): ReactNode => {
        // A `setup connect_connector` call leaves its connect card under the round.
        const connectorIds = targetRow._tag === 'ToolActivity' && !readOnly ? connectorCardIds(targetRow.items) : [];
        const connectorCards = connectorIds.length
          ? connectorIds.map((id) => createElement(ConnectorChatCard, { key: id, id }))
          : null;
        if (!agentMode) {
          // A task report a hand-off line already shows paints nothing; the
          // turn's hand-off lines sit under its reply (or its working row while
          // it runs), as in a chat.
          if (taskReportHidden(whole, placeOf(targetIndex), waiting)) return null;
          // A chat dates its own bubbles (agentChatPlace); the coding transcript marks where the date changes, decided
          // again on every draw so a message stamped after its row appeared is filed under its settled time.
          const dayDivider = transcriptDayDividerAt(targetRows, targetIndex, {
            historyStart,
            hidden: (back) => taskReportHidden(whole, placeOf(back), waiting),
            loop: latestRef.current.turnLoop,
          });
          const node = rowNode(targetRow, seat, dayDivider);
          const block = handoffBlock(targetRows, targetIndex);
          // A round's connect card coming in place eases the row open to it; a round that paints nothing stays blank.
          const connectorSeat =
            targetRow._tag === 'ToolActivity' && !readOnly && (connectorIds.length > 0 || !paintsNothing(node))
              ? createElement(HeightSeat, { motionKey: connectorIds.length }, connectorCards)
              : null;
          return connectorSeat || block ? createElement(Fragment, null, node, block, connectorSeat) : node;
        }
        return agentChatRow(targetRow, targetIndex, targetRows, seat, {
          rowNode,
          label: currentLabel,
          homeAgent,
          inRoom,
          roomTyping: currentRoomTyping,
          questionCard,
          cardKey,
          disclosureScope,
          connectorCards,
          waiting,
        });
      };
      if (tails.has(rows)) tailKey = tails.get(rows);
      else {
        for (let at = rows.length - 1; at >= 0; at -= 1) {
          const candidate = rows[at];
          if (candidate._tag === 'Thinking' || candidate._tag === 'BandRest' || candidate._tag === 'TurnGap') continue;
          // A call a quiet chat leaves out or a report a hand-off line shows paints nothing: no row comes after the text.
          if (paintsNothing(renderRow(candidate, at, rows, { cards: null, placed: false }))) continue;
          tailKey = candidate.key;
          break;
        }
        tails.set(rows, tailKey);
      }
      if (row._tag === 'BandRest') return rowNode(row);
      const own = placeOf(index);
      const { cards, visualized, revealed, carries, previewContext } = turnCards(whole, own, row, {
        settledItems: currentSettledItems,
        settledTurnKeys: currentSettledTurnKeys,
        disclosureScope,
        snapshotBusy,
        cardProps: agentMode ? { compact: true, frame: asideRow } : null,
      });
      const seat: TurnCardsSeat = { cards, placed: false, visualized, revealed, carries, previewContext };
      const waitEnded = taskWaitEndedAt(whole, own);
      const waitPrompt = taskWaitPromptAt(whole, own);
      const renderedNode = renderRow(row, index, rows, seat);
      const isTaskWaitRow =
        row._tag === 'AssistantPart' &&
        row.item.kind === 'notice' &&
        row.item.routine &&
        typeof row.item.routine === 'object' &&
        (row.item.routine as { kind?: unknown; status?: unknown }).kind === 'task' &&
        (row.item.routine as { kind?: unknown; status?: unknown }).status === 'blocked';
      const node =
        renderedNode != null && isTaskWaitRow && (waitEnded !== undefined || !waitPrompt)
          ? createElement(
              TaskWaitStateContext.Provider,
              { value: { ended: waitEnded, prompt: waitPrompt } },
              renderedNode
            )
          : renderedNode;
      const carded = cards && !seat.placed ? createElement(Fragment, null, node, cards) : node;
      // A room member's handed-off questions, under its newest words.
      const seated = roomQuestionSeatsAt(rows, index, currentAsking);
      const shown = seated.length
        ? createElement(
            Fragment,
            null,
            carded,
            arrivingAside(
              seated.map((speaker) => createElement(RoomHandoffQuestions, { key: speaker, speaker })),
              seated.join('\n')
            )
          )
        : carded;
      // A child's line follows the row recorded last before its reveal.
      const peeks = childSurfacePeeksAt(rows, index, childPeeks);
      if (!peeks.length) return shown;
      const lines = createElement(ChildSurfacePeekLines, { sessionId: disclosureScope, peeks });
      const seatLines = agentMode
        ? arrivingAside(lines, peeks.length)
        : createElement(HeightSeat, { motionKey: peeks.length, arrives: true }, lines);
      return createElement(Fragment, null, shown, seatLines);
    },
    [
      agentMode,
      askingKey,
      cardKey,
      childPeeks,
      disclosureScope,
      historyStart,
      homeAgent,
      inRoom,
      liveCommandBusy,
      liveCommandStatus,
      liveEffort,
      liveHasApproval,
      liveOutput,
      liveThinking,
      loopSettledKey,
      optimisticActivityStartedAt,
      questionCard,
      readOnly,
      renderAssistantRow,
      retryDisabled,
      roomLabel,
      roomTypingKey,
      snapshotBusy,
      snapshotSessionId,
      spinnerFeed,
      stableOnOpenSettings,
      stableRetryTurn,
      waiting,
    ]
  );

  return useMemo(() => ({ renderTranscriptRow, turnLoop, turnEndWork }), [renderTranscriptRow, turnLoop, turnEndWork]);
}

/** A row of an agent's chat: bubbles, typing rows and the cards a turn leaves
 *  beside them. */
function agentChatRow(
  row: TranscriptRowModel,
  index: number,
  rows: readonly TranscriptRowModel[],
  seat: TurnCardsSeat,
  {
    rowNode,
    label,
    homeAgent,
    inRoom,
    roomTyping,
    questionCard,
    cardKey,
    disclosureScope,
    connectorCards,
    waiting,
  }: {
    rowNode: (row: TranscriptRowModel) => ReactNode;
    label: ReturnType<typeof useRoomContacts>['label'];
    homeAgent: string;
    inRoom: boolean;
    roomTyping: ReturnType<typeof roomTypingOf>;
    questionCard: ReactNode;
    cardKey: string | undefined;
    disclosureScope: string;
    connectorCards: readonly ReactNode[] | null;
    waiting: ReadonlySet<string>;
  }
): ReactNode {
  // The turn's hand-off lines, at the row that carries them (handoffLinesAt).
  const block = handoffBlock(rows, index);
  // No working status in a chat: while the agent works, a typing bubble
  // under its face (an approval it waits on docks above the composer).
  if (row._tag === 'Thinking') {
    return thinkingBand(rows, index, { inRoom, roomTyping, questionCard, label, homeAgent, block });
  }
  const item = row._tag === 'AssistantPart' ? row.item : undefined;
  if (item?.kind === 'notice' && item.room?.kind === 'typing') {
    const speaker = item.room.speaker || '';
    const member = label(speaker);
    return createElement(AgentTypingRow, {
      member: item.room.name ? { ...member, name: item.room.name } : member,
      lead: agentTypingLead(rows, index, speaker, cardKey),
      deciding: item.room.deciding === true,
    });
  }
  // A quiet pass paints nothing: no empty bubble row (its gap shook the
  // thread as members passed), so the list gives it no room (TranscriptList.tsx).
  if (roomPassIsQuiet(item) || taskReportHidden(rows, index, waiting) || routineReplyIsQuiet(item)) return null;
  const handoffLines = row._tag === 'ToolActivity' && block ? asideRow(block) : null;
  if (row._tag === 'ToolActivity') {
    const aside = toolRoundAside(row.items, rows, index, {
      connectorCards,
      handoffLines,
      cardKey,
      disclosureScope,
    });
    if (aside !== undefined) return aside;
  }
  // A routine fire's turn opens with its marker row (agent-chat-row.tsx).
  if (row._tag === 'UserMessage' && chatRoutineTriggerOf(row.item)) {
    return asideRow(createElement(AgentRoutineTrigger, { item: row.item, sessionId: disclosureScope }));
  }
  const place = agentChatPlace(rows, index, cardKey);
  const speaker = place?.side === 'agent' ? place.speaker || homeAgent : '';
  const member = speaker ? label(speaker) : null;
  const named = member && item?.room?.name ? { ...member, name: item.room.name } : member;
  // Agent mode has no coding chrome: the completion footer stays out, and the
  // changed-files card moves out of the bubble into the column below it.
  // A greeting's suggestions comment (greeting-suggestions.ts) leaves its text.
  const shown = chatShownRow(row, item);
  // A routine result is one card per run of that routine, painted at its
  // latest result (the earlier rows fold into it); an old result row
  // without its marker reads as the agent's own words.
  const routine = chatRoutineOf(item);
  const group = routine ? routineGroupOf(rows, index, cardKey) : null;
  if (group && group.at(-1) !== index) return null;
  const runs = group?.map((at) => (rows[at] as { item: TranscriptItem }).item) ?? [];
  const cardPlace =
    group && place ? { ...place, first: agentChatPlace(rows, group[0], cardKey)?.first ?? place.first } : place;
  // Another bot's message into this chat is that bot's bubble (place.bot),
  // never the user's; its answer to this chat's send is its report card.
  const botMessage = row._tag === 'UserMessage' && place?.bot ? row.item : undefined;
  const body = chatRowBody({
    routine: Boolean(routine),
    runs,
    botMessage,
    item,
    disclosureScope,
    plain: () => rowNode(shown),
  });
  // The turn's last reply carries its hand-off lines, under the bubble and its time.
  const after = row._tag === 'ToolActivity' ? undefined : block;
  const copyText = chatCopyText(rows, index, Boolean(routine));
  const bubble = createElement(
    AgentChatRow,
    { place: cardPlace, member: named, card: Boolean(routine), after, copyText },
    body
  );
  // The turn's end seats its visualize cards under its reply (or the error
  // that ended it). A bot chat shows no changed-files card: the conversation
  // is about the result, not the diff.
  const changes = row._tag === 'AssistantPart' || row._tag === 'Error' ? row.turnChanges : undefined;
  const showChanges = Boolean(changes) && seat.revealed !== false;
  // A turn status row ("Worked for …", compaction) shows nothing.
  if (place?.side === 'hidden' && !showChanges) return null;
  if (showChanges) seat.placed = true;
  const line = showChanges ? createElement(Fragment, null, bubble, seat.cards) : bubble;
  // A round that held an answered question: its connect card goes under the
  // question summary (a card-only round returned it above).
  return withHandoffLines(
    handoffLines,
    connectorCards ? createElement(Fragment, null, line, arrivingAside(connectorCards, connectorCards.length)) : line
  );
}
