import { agentIdOfHomeSession } from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import { splitAskUser, toolCallsOf } from './ask-user-record';
import { turnOf } from './conversation-turn-index';
import { CarriedFacts, carriedFold, carriedLatest } from './list-carry';
import { asRecord } from './text-format';
import { desktopToolDisplayIdentity } from './transcript-tool-core';
import { toolActivityResultValue } from './transcript-tool-result';
import type { TranscriptItem } from './desktop-types';
import { messageSenderOf } from './message-sender';
import { opensLocalDay, type TranscriptRowModel } from './transcript-rows';
import {
  type RoutineTrigger,
  isRoutineQuietReply,
  normalizeRoutineTrigger,
} from '../shared/core-src/runtime/shared/routine-trigger.mjs';

export type AgentChatSide = 'agent' | 'user' | 'aside' | 'hidden';
export interface AgentChatPlace {
  side: AgentChatSide;
  /** The speaking member in a room; '' for the thread's own agent. */
  speaker: string;
  /** `kind:name` of the routine whose result this bubble is. */
  source?: string;
  /** Another bot's message into this chat: its name carries the "봇" tag. */
  bot?: boolean;
  /** Another session's message: it carries its own sender and time, so it joins no run and is no part of the user's. */
  sentIn?: boolean;
  first: boolean;
  last: boolean;
  /** The key of the run's next bubble; none on its last. */
  next?: string;
  /** The row's own time (0 when it has none). */
  at: number;
  /** A date divider goes above this row. */
  newDay: boolean;
}

function rowItem(row: TranscriptRowModel | undefined): TranscriptItem | undefined {
  return row && (row._tag === 'UserMessage' || row._tag === 'AssistantPart') ? row.item : undefined;
}

/** A routine result notice (routine-result.mjs `routine` marker); null for
 *  any other row, and for the "results omitted" line. */
export function chatRoutineOf(item: TranscriptItem | undefined): {
  kind: 'schedule' | 'webhook';
  name: string;
  failed: boolean;
  /** The run is still going (a live row its result replaces). */
  running: boolean;
  /** The run finished but its result did not reach this thread. */
  deliveryFailed: boolean;
  summary: string;
  runSessionId: string;
  /** A failed run's stored class and whether it switched the routine off. */
  reason: string;
  paused: boolean;
} | null {
  const routine = item?.kind === 'notice' && item.routine && typeof item.routine === 'object' ? item.routine : null;
  const { kind, name, status, summary, delivery, runSessionId, reason, paused } = (routine ?? {}) as Record<
    string,
    unknown
  >;
  // A task session's report (agent-task-line.tsx) is its own card, not a routine.
  if (typeof name !== 'string' || !name || kind === 'task') return null;
  return {
    kind: kind === 'webhook' ? 'webhook' : 'schedule',
    name,
    failed: status === 'failed',
    running: status === 'running',
    deliveryFailed: delivery === 'failed',
    summary: typeof summary === 'string' ? summary : '',
    runSessionId: typeof runSessionId === 'string' ? runSessionId : '',
    reason: typeof reason === 'string' ? reason : '',
    paused: paused === true,
  };
}

/** The routine fire a user row delivered (routine-trigger.mjs); null for any other row. */
export function chatRoutineTriggerOf(item: TranscriptItem | undefined): RoutineTrigger | null {
  return item?.kind === 'user' ? normalizeRoutineTrigger(item.routineTrigger) : null;
}

/** A room member's pass that left no trace (RoomTranscriptRow renders null):
 *  only a failed turn shows a line. */
export function roomPassIsQuiet(item: TranscriptItem | undefined): boolean {
  return item?.kind === 'notice' && item.room?.kind === 'pass' && !item.room.failed;
}

/** A routine turn's "nothing new" reply (routine-trigger.mjs ROUTINE_QUIET):
 *  kept in the record, painted as nothing. */
export function routineReplyIsQuiet(item: TranscriptItem | undefined): boolean {
  return item?.kind === 'assistant' && isRoutineQuietReply(item.text);
}

const TASK_REPORT_SHOWN = new Set(['blocked', 'completed', 'failed', 'cancelled']);

/** A task session's report that paints nothing (agent-task-line.tsx): its
 *  start and progress. Only a wait for the user and the turn's end show. */
export function taskReportIsQuiet(routine: unknown): boolean {
  const record = asRecord(routine);
  return record?.kind === 'task' && !TASK_REPORT_SHOWN.has(String(record.status ?? ''));
}

/** Where each member of a group room last spoke, by row, carried on from the rows a frame made them from. */
const newestSpeech = carriedLatest((row: TranscriptRowModel, at: number) => {
  const item = 'item' in row ? (row.item as TranscriptItem | undefined) : undefined;
  return item?.kind === 'notice' && item.room?.kind === 'speech' && item.room.speaker
    ? ([item.room.speaker, at] as const)
    : undefined;
});

/** The members of `asking` whose handed-off question cards `rows[index]` of a
 *  group room carries (agent-task-line.tsx RoomHandoffQuestions): each under
 *  its newest words, a member with none in view under the last row. */
export function roomQuestionSeatsAt(
  rows: readonly TranscriptRowModel[],
  index: number,
  asking: readonly string[]
): string[] {
  if (!asking.length) return [];
  const seats = newestSpeech(rows);
  return asking.filter((speaker) => (seats.get(speaker) ?? rows.length - 1) === index);
}

/** A group room's typing row: the host's transient overlay naming who speaks
 *  now, appended under a fresh id per turn and dropped between turns. */
export function isRoomTypingItem(item: TranscriptItem | undefined): boolean {
  return item?.kind === 'notice' && item.room?.kind === 'typing';
}

/** A tool round's `session` calls, aggregated members included, in call
 *  order: the call and its arguments. */
function sessionCallsOf(items: readonly TranscriptItem[]): { member: TranscriptItem; args: Record<string, unknown> }[] {
  const calls: { member: TranscriptItem; args: Record<string, unknown> }[] = [];
  for (const item of items) {
    for (const member of toolCallsOf(item)) {
      if (member.kind !== 'tool') continue;
      const identity = desktopToolDisplayIdentity(member.name, member.args);
      const args = asRecord(identity.args);
      if (identity.name === 'session' && args) calls.push({ member, args });
    }
  }
  return calls;
}

export type TerminalTaskStatus = 'completed' | 'failed' | 'cancelled';

/** Work an agent handed to a session in one `session` call, which reports
 *  back when that session's turn ends: an accepted send to an ordinary
 *  session or to another bot's chat (`agentId`, that bot; '' otherwise), or a
 *  task session it created (`created`; `name` its title then, '' for a send).
 *  `sendId`: the id the send's result named; its terminal report carries it. */
export type Handoff = {
  id: string;
  sessionId: string;
  sendId: string;
  agentId: string;
  name: string;
  created: boolean;
  /** The first line of the session's latest progress update since this
   *  hand-off (a hidden `working` report), shown by its line while it works. */
  progress?: string;
  /** The newest hand-off to its session: its line carries that
   *  session's pending question card (agent-task-line.tsx). */
  prompt?: boolean;
  /** Terminal status once its report landed: the line keeps its place and updates in place. */
  ended?: TerminalTaskStatus;
};

function itemHandoffs(item: TranscriptItem): Handoff[] {
  const handoffs: Handoff[] = [];
  for (const { member, args } of sessionCallsOf([item])) {
    const result = asRecord(toolActivityResultValue(member));
    if (member.isError || result?.reportsBack === false) continue;
    const id = String(member.id ?? handoffs.length);
    const sessionId = typeof args.session_id === 'string' ? args.session_id.trim() : '';
    if (args.action === 'send' && sessionId && result?.accepted === true) {
      const sendId = typeof result.sendId === 'string' ? result.sendId : '';
      handoffs.push({ id, sessionId, sendId, agentId: agentIdOfHomeSession(sessionId), name: '', created: false });
    }
    const created = typeof result?.session_id === 'string' ? result.session_id : '';
    if (args.action === 'create' && args.notify !== false && created) {
      const name = typeof result?.title === 'string' ? result.title : '';
      handoffs.push({ id, sessionId: created, sendId: '', agentId: '', name, created: true });
    }
  }
  return handoffs;
}

// Stored items do not change: each is parsed once, not on every snapshot.
const itemHandoffsCache = new WeakMap<TranscriptItem, Handoff[]>();

/** The handoffs among a tool round's calls, in call order. */
function handoffsOf(items: readonly TranscriptItem[]): Handoff[] {
  return items.flatMap((item) => {
    let handoffs = itemHandoffsCache.get(item);
    if (!handoffs) {
      handoffs = itemHandoffs(item);
      itemHandoffsCache.set(item, handoffs);
    }
    return handoffs;
  });
}

const TASK_REPORT_ENDED = new Set(['completed', 'failed', 'cancelled']);

/** A progress update's line (routine-result.mjs agentTaskMessage `line`;
 *  an older row has only its one-line summary). */
function progressLineOf(record: Record<string, unknown>): string {
  const line = typeof record.line === 'string' && record.line ? record.line : record.summary;
  return typeof line === 'string' ? line.trim() : '';
}

/** The sends a terminal task report answers: one turn can answer several
 *  sends folded into it, and its report lists them all (`sendIds`, with
 *  `sendId` the first). null for any other record. */
function reportEnds(
  record: Record<string, unknown> | null
): { sessionId: string; status: TerminalTaskStatus; sendIds: string[] } | null {
  if (record?.kind !== 'task' || typeof record.sessionId !== 'string') return null;
  const status = String(record.status);
  if (!TASK_REPORT_ENDED.has(status)) return null;
  const sendIds = [record.sendId, ...(Array.isArray(record.sendIds) ? record.sendIds : [])].filter(
    (id): id is string => typeof id === 'string' && id !== ''
  );
  return { sessionId: record.sessionId, status: status as TerminalTaskStatus, sendIds };
}

/** What a list's hand-offs paint, by row index. */
type HandoffIndex = {
  /** The hand-off lines the row paints, in call order. */
  lines: ReadonlyMap<number, Handoff[]>;
  /** The wait reports a later wait in the same episode supersedes: they paint nothing. */
  supersededWaits: ReadonlyMap<number, true>;
  /** Visible wait rows whose session later ended: their terminal status so the
   *  line updates in place instead of vanishing. */
  waitEnded: ReadonlyMap<number, TerminalTaskStatus>;
  /** Visible wait rows that carry their session's pending question card. */
  waitPrompts: ReadonlyMap<number, true>;
};
type HandoffPlaces = Pick<HandoffIndex, 'lines' | 'supersededWaits'>;
type ValueAt<M> = M extends ReadonlyMap<number, infer V> ? V : never;

const NO_HANDOFFS: Handoff[] = [];
const NO_HANDOFF_INDEX: HandoffIndex = {
  lines: new Map(),
  supersededWaits: new Map(),
  waitEnded: new Map(),
  waitPrompts: new Map(),
};

/** The task report a row holds; null for any other row. */
function taskReportOf(row: TranscriptRowModel | undefined): Record<string, unknown> | null {
  if (row?._tag !== 'AssistantPart' || row.item.kind !== 'notice') return null;
  const record = asRecord(row.item.routine);
  return record?.kind === 'task' ? record : null;
}

/** The session a wait report is of; '' for any other report, and for one that names none. */
const waitingSessionOf = (report: Record<string, unknown>): string =>
  report.status === 'blocked' && typeof report.sessionId === 'string' ? report.sessionId : '';

/** An index made from another with some places changed: a map none of them moved in is the one the other holds. */
class HandoffPatch {
  index: HandoffIndex;
  private readonly moved = new Set<number>();
  private readonly copied = new Set<keyof HandoffIndex>();

  constructor(private readonly prior: HandoffIndex) {
    this.index = prior;
  }

  /** `at` holds `value`; undefined: nothing. */
  put<N extends keyof HandoffIndex>(name: N, at: number, value: ValueAt<HandoffIndex[N]> | undefined): void {
    if (this.index[name].get(at) === value) return;
    if (this.index === this.prior) {
      this.index = { ...this.prior };
      movedFrom.set(this.index, { prior: new WeakRef(this.prior), moved: [] });
    }
    if (!this.copied.has(name)) {
      this.copied.add(name);
      this.index[name] = new Map(this.index[name] as Map<number, never>) as HandoffIndex[N];
    }
    const places = this.index[name] as Map<number, unknown>;
    if (value === undefined) places.delete(at);
    else places.set(at, value);
    if ((name !== 'lines' && name !== 'supersededWaits') || this.moved.has(at)) return;
    this.moved.add(at);
    movedFrom.get(this.index)?.moved.push(at);
  }
}

/** The index each was made from, and the rows whose lines or wait it changed. */
const movedFrom = new WeakMap<HandoffPlaces, { prior: WeakRef<HandoffIndex>; moved: number[] }>();

/** A hand-off, or a wait report of a session (no `handoff`), at its row. */
type HandoffEvent = {
  readonly at: number;
  readonly sessionId: string;
  readonly sendId: string;
  readonly handoff?: Handoff;
  readonly turnKey?: string;
  /** The line the hand-off paints as the reports read so far have it; null for none. */
  line?: Handoff | null;
};
type SessionEnd = { status: TerminalTaskStatus; at: number };
/** Events, newest first: one more leaves the ones before as they are. */
type EventChain = { readonly event: HandoffEvent; readonly rest: EventChain | undefined };

function* newestFirst(chain: EventChain | undefined): Generator<HandoffEvent> {
  for (let link = chain; link; link = link.rest) yield link.event;
}

const chainOf = (events: readonly HandoffEvent[]): EventChain | undefined =>
  events.reduceRight<EventChain | undefined>((rest, event) => ({ event, rest }), undefined);

/** What a list's hand-offs and task reports say of one another, read in order; each fact is taken back with the row that
 *  gave it.
 *
 *  A hand-off or wait ends with the first report that names its send, wherever that stands; else with the nearest report
 *  after it that names no send; else, when it has no send id itself, with the nearest report after it. Those one report
 *  ends are an episode, and so are a session's open ones: an episode's single line sits on its latest wait when it has
 *  one, else on its hand-offs, so loading older rows never moves a visible wait line or remounts its question card. The
 *  newest hand-off or wait of a session carries its question card. */
class HandoffLedger {
  private readonly named = new CarriedFacts<string, SessionEnd>();
  private readonly sent = new CarriedFacts<string, EventChain | undefined>();
  /** Per session, those no report named the send of and no unnamed end followed. */
  private readonly unnamed = new CarriedFacts<string, EventChain | undefined>();
  private readonly ends = new CarriedFacts<HandoffEvent, SessionEnd>();
  private readonly episodes = new CarriedFacts<SessionEnd, EventChain | undefined>();
  /** An episode's latest wait: by its end, a session's open one by the session. */
  private readonly latestWait = new CarriedFacts<SessionEnd | string, HandoffEvent | undefined>();
  private readonly newest = new CarriedFacts<string, HandoffEvent>();
  private readonly updates = new CarriedFacts<string, { at: number; line: string }>();

  private readonly changed = new Set<HandoffEvent>();
  private readonly newestMoved = new Set<string>();
  private readonly updated = new Set<string>();
  /** The episodes whose latest wait moved, and the oldest place it had meanwhile. */
  private readonly waitMoved = new Map<SessionEnd | string, number>();

  endOf(event: HandoffEvent): TerminalTaskStatus | undefined {
    return this.ends.get(event)?.status;
  }

  /** Whether the event has a line: no later wait of its episode took it. */
  shows(event: HandoffEvent): boolean {
    return this.waitPlace(this.episodeOf(event)) <= event.at;
  }

  isNewest(event: HandoffEvent): boolean {
    return this.newest.get(event.sessionId) === event;
  }

  add(event: HandoffEvent): void {
    const { at, sessionId, sendId } = event;
    const last = this.newest.get(sessionId);
    if (last) this.changed.add(last);
    this.newest.set(at, sessionId, event);
    this.changed.add(event);
    const send = `${sessionId}\0${sendId}`;
    if (sendId) this.sent.set(at, send, { event, rest: this.sent.get(send) });
    const end = sendId ? this.named.get(send) : undefined;
    if (end) {
      this.ends.set(at, event, end);
      this.episodes.set(at, end, { event, rest: this.episodes.get(end) });
    } else {
      this.unnamed.set(at, sessionId, { event, rest: this.unnamed.get(sessionId) });
    }
    if (!event.handoff) this.setLatestWait(at, end ?? sessionId, event);
  }

  progress(at: number, sessionId: string, line: string): void {
    if (!sessionId) return;
    this.updates.set(at, sessionId, { at, line });
    this.updated.add(sessionId);
  }

  end(at: number, sessionId: string, status: TerminalTaskStatus, sendIds: readonly string[]): void {
    const end: SessionEnd = { status, at };
    const joining = new Set<HandoffEvent>();
    for (const sendId of sendIds) {
      const send = `${sessionId}\0${sendId}`;
      if (this.named.has(send)) continue;
      this.named.set(at, send, end);
      for (const event of newestFirst(this.sent.get(send))) joining.add(event);
    }
    const unnamed = [...newestFirst(this.unnamed.get(sessionId))];
    const left = sendIds.length ? unnamed.filter((event) => !joining.has(event)) : [];
    for (const event of unnamed) {
      if (!sendIds.length || (!event.sendId && !this.ends.has(event))) joining.add(event);
    }
    if (joining.size === 0) return;
    if (left.length < unnamed.length) this.unnamed.set(at, sessionId, chainOf(left));
    const parted = new Set([...joining].map((event) => this.episodeOf(event)));
    for (const event of joining) {
      this.ends.set(at, event, end);
      this.changed.add(event);
    }
    for (const episode of parted) {
      if (typeof episode !== 'string') {
        const staying = [...newestFirst(this.episodes.get(episode))].filter((event) => !joining.has(event));
        this.episodes.set(at, episode, chainOf(staying));
      }
      this.setLatestWait(at, episode, this.latestWaitAmong(episode));
    }
    this.episodes.set(at, end, chainOf([...joining].sort((a, b) => b.at - a.at)));
    this.setLatestWait(at, end, this.latestWaitAmong(end));
  }

  rewind(from: number): void {
    this.newest.rewind(from, (sessionId, held) => {
      if (held) this.changed.add(held);
      this.newestMoved.add(sessionId);
    });
    this.updates.rewind(from, (sessionId) => this.updated.add(sessionId));
    this.ends.rewind(from, (event) => this.changed.add(event));
    this.latestWait.rewind(from, (episode, held) => this.noteWait(episode, held));
    this.named.rewind(from);
    this.sent.rewind(from);
    this.unnamed.rewind(from);
    this.episodes.rewind(from);
    for (const event of this.changed) if (event.at >= from) this.changed.delete(event);
  }

  /** The events that read otherwise than when this was last asked, each hand-off's line made again. */
  takeChanged(): readonly HandoffEvent[] {
    for (const sessionId of this.newestMoved) {
      const event = this.newest.get(sessionId);
      if (event) this.changed.add(event);
    }
    for (const sessionId of this.updated) {
      for (const event of this.membersOf(sessionId)) {
        // The ones before an open wait paint no line.
        if (event.at < this.waitPlace(sessionId)) break;
        this.changed.add(event);
      }
    }
    for (const [episode, place] of this.waitMoved) {
      const lowest = Math.min(place, this.waitPlace(episode));
      for (const event of this.membersOf(episode)) {
        if (event.at < lowest) break;
        this.changed.add(event);
      }
    }
    const changed = [...this.changed];
    for (const event of changed) {
      if (event.handoff) event.line = this.shows(event) ? this.lineOf(event.handoff, event) : null;
    }
    for (const noted of [this.changed, this.newestMoved, this.updated, this.waitMoved]) noted.clear();
    return changed;
  }

  private lineOf(handoff: Handoff, event: HandoffEvent): Handoff {
    const ended = this.endOf(event);
    const update = ended ? undefined : this.updates.get(event.sessionId);
    return {
      ...handoff,
      ...(ended ? { ended } : {}),
      ...(update && update.at > event.at ? { progress: update.line } : {}),
      ...(this.isNewest(event) ? { prompt: true } : {}),
    };
  }

  private episodeOf(event: HandoffEvent): SessionEnd | string {
    return this.ends.get(event) ?? event.sessionId;
  }

  /** An episode's events, newest first. */
  private *membersOf(episode: SessionEnd | string): Generator<HandoffEvent> {
    const events = typeof episode === 'string' ? this.unnamed.get(episode) : this.episodes.get(episode);
    for (const event of newestFirst(events)) if (this.episodeOf(event) === episode) yield event;
  }

  private latestWaitAmong(episode: SessionEnd | string): HandoffEvent | undefined {
    for (const event of this.membersOf(episode)) if (!event.handoff) return event;
    return undefined;
  }

  private waitPlace(episode: SessionEnd | string): number {
    return this.latestWait.get(episode)?.at ?? -1;
  }

  private noteWait(episode: SessionEnd | string, held: HandoffEvent | undefined): void {
    this.waitMoved.set(episode, Math.min(this.waitMoved.get(episode) ?? Number.POSITIVE_INFINITY, held?.at ?? -1));
  }

  private setLatestWait(at: number, episode: SessionEnd | string, wait: HandoffEvent | undefined): void {
    const held = this.latestWait.get(episode);
    if (held === wait) return;
    this.noteWait(episode, held);
    this.latestWait.set(at, episode, wait);
  }
}

/** The row a turn's hand-off lines sit at: its live reply, else its live band, else its last finished reply that paints;
 *  undefined when it has none. Read from the turn index, which holds the turn's rows of each kind. */
function handoffAnchor(rows: readonly TranscriptRowModel[], turnKey: string): number | undefined {
  const turn = turnOf(rows, turnKey);
  if (!turn) return undefined;
  let band: number | undefined;
  for (let place = turn.liveRows.length - 1; place >= 0; place -= 1) {
    const at = turn.liveRows[place];
    const row = rows[at];
    if (row._tag === 'Thinking') band ??= at;
    else if (row._tag === 'AssistantPart' && row.item.kind === 'assistant') return at;
  }
  if (band !== undefined) return band;
  for (let place = turn.replyRows.length - 1; place >= 0; place -= 1) {
    const at = turn.replyRows[place];
    const row = rows[at];
    if (row._tag !== 'AssistantPart' || row.live) continue;
    if (!agentReplyUnfinished(row.live, row.item) && !routineReplyIsQuiet(row.item)) return at;
  }
  return undefined;
}

/** Whether a turn's hand-off lines can sit at the row (`handoffAnchor`). */
function canAnchor(row: TranscriptRowModel): boolean {
  return row._tag === 'Thinking' || (row._tag === 'AssistantPart' && row.item.kind === 'assistant');
}

/** A turn that handed work off, and where its lines stand. */
interface HandoffTurn {
  /** Its rounds with hand-offs, oldest first: the row and its hand-offs. */
  rounds: { at: number; events: HandoffEvent[] }[];
  /** The hand-offs of those rounds that paint a line. */
  shown: [number, Handoff[]][];
  /** The row all its lines sit at (undefined: each round carries its own), and the turn that row is of. */
  anchor: number | undefined;
  anchorTurn: string | undefined;
  /** The rows its lines were put at. */
  placed: number[];
}

/** What a hand-off index is carried on with. */
interface HandoffCarry {
  /** The rows last read. */
  rows: readonly TranscriptRowModel[];
  ledger: HandoffLedger;
  /** The rows that handed work off (in `turnKey`) or wait for the user (without one), oldest first. */
  places: { at: number; turnKey?: string }[];
  waits: Map<number, HandoffEvent>;
  turns: Map<string, HandoffTurn>;
  /** The lines each turn puts at a row: a row two turns share shows those of the turn whose last round is the older. */
  standing: Map<number, Map<string, Handoff[]>>;
  /** The turns with hand-offs, by the turn of the row their lines sit at, and by the key of the turn index entry they
   *  are read from (a message a turn took mid-run shares its entry). */
  anchoredIn: Map<string, Set<string>>;
  sharing: Map<string, Set<string>>;
  /** Whether a row that can anchor lines ever came: none has an anchor before, and the turn index is not asked for. */
  anchorCame: boolean;
  /** Whether the turns with hand-offs were read for their anchors, and are kept in the two above. */
  anchorsRead: boolean;
  /** Since the index was made: the turns a row of which came, went or changed, those a round of which did, and the wait
   *  rows that did. */
  touched: Set<string>;
  changedTurns: Set<string>;
  changedWaits: Set<number>;
}

const addTo = <K, V>(
  sets: { get(key: K): Set<V> | undefined; set(key: K, value: Set<V>): unknown },
  key: K,
  value: V
) => {
  const set = sets.get(key);
  if (set) set.add(value);
  else sets.set(key, new Set([value]));
};

/** The turns whose anchor may have moved: a row of theirs changed, or one of the turn their lines sit in, or of a turn
 *  that shares their index entry. */
function turnsToAnchor(state: HandoffCarry, rows: readonly TranscriptRowModel[]): Set<string> {
  const again = new Set<string>();
  if (!state.anchorCame) return again;
  if (!state.anchorsRead) {
    state.anchorsRead = true;
    return new Set(state.turns.keys());
  }
  for (const turnKey of state.touched) {
    if (state.turns.has(turnKey)) again.add(turnKey);
    for (const anchored of state.anchoredIn.get(turnKey) ?? []) again.add(anchored);
    const entry = turnOf(rows, turnKey);
    const sharers = entry && state.sharing.get(entry.key);
    for (const sharer of sharers ?? []) {
      if (state.turns.has(sharer) && turnOf(rows, sharer) === entry) again.add(sharer);
      else sharers?.delete(sharer);
    }
  }
  return again;
}

/** Finds the row a turn's lines sit at, and keeps what tells when it may move. */
function anchorTurn(
  state: HandoffCarry,
  rows: readonly TranscriptRowModel[],
  turnKey: string,
  turn: HandoffTurn
): void {
  if (turn.anchorTurn !== undefined) state.anchoredIn.get(turn.anchorTurn)?.delete(turnKey);
  turn.anchor = handoffAnchor(rows, turnKey);
  turn.anchorTurn = turn.anchor === undefined ? undefined : rows[turn.anchor]?.turnKey;
  if (turn.anchorTurn !== undefined) addTo(state.anchoredIn, turn.anchorTurn, turnKey);
  // A turn with no row to anchor at yet gains one when a turn that shares its entry does.
  const entry = turnOf(rows, turnKey);
  if (entry) addTo(state.sharing, entry.key, turnKey);
}

/** Puts a turn's lines at its anchor, or each round's at the round; `moved` gains the rows it left and the ones it took. */
function placeTurn(state: HandoffCarry, turnKey: string, turn: HandoffTurn, moved: Set<number>): void {
  const { anchor, shown } = turn;
  const lines: [number, Handoff[]][] =
    anchor === undefined || shown.length === 0 ? shown : [[anchor, shown.flatMap(([, open]) => open)]];
  for (const at of turn.placed) {
    state.standing.get(at)?.delete(turnKey);
    moved.add(at);
  }
  for (const [at, open] of lines) {
    const there = state.standing.get(at) ?? new Map<string, Handoff[]>();
    state.standing.set(at, there.set(turnKey, open));
    moved.add(at);
  }
  turn.placed = lines.map(([at]) => at);
}

/** The lines row `at` shows; undefined when none stand there. */
function linesStanding(state: HandoffCarry, at: number): Handoff[] | undefined {
  const there = state.standing.get(at);
  let first = Number.POSITIVE_INFINITY;
  let lines: Handoff[] | undefined;
  for (const [turnKey, open] of there ?? []) {
    const last = state.turns.get(turnKey)?.shown.at(-1)?.[0] ?? -1;
    if (last >= first) continue;
    first = last;
    lines = open;
  }
  if (!lines) state.standing.delete(at);
  return lines;
}

const emptyCarry = (): HandoffCarry => ({
  rows: [],
  ledger: new HandoffLedger(),
  places: [],
  waits: new Map(),
  turns: new Map(),
  standing: new Map(),
  anchoredIn: new Map(),
  sharing: new Map(),
  anchorCame: false,
  anchorsRead: false,
  touched: new Set(),
  changedTurns: new Set(),
  changedWaits: new Set(),
});

function readTaskReport(state: HandoffCarry, at: number, report: Record<string, unknown>): void {
  const { ledger } = state;
  const ends = reportEnds(report);
  if (ends) {
    ledger.end(at, ends.sessionId, ends.status, ends.sendIds);
    return;
  }
  const line = report.status === 'working' ? progressLineOf(report) : '';
  if (line && typeof report.sessionId === 'string') ledger.progress(at, report.sessionId, line);
  const sessionId = waitingSessionOf(report);
  if (!sessionId) return;
  const wait: HandoffEvent = { at, sessionId, sendId: typeof report.sendId === 'string' ? report.sendId : '' };
  ledger.add(wait);
  state.waits.set(at, wait);
  state.places.push({ at });
  state.changedWaits.add(at);
}

/** The hand-off index of a row list. Rows carried on from ones already indexed (list-carry.ts) are read from the first
 *  that changed, and what a hand-off or report among them says is noted on the ones of its session it bears on
 *  (`HandoffLedger`): a turn's lines are made again only when one of its hand-offs reads otherwise, and its anchor is read
 *  only when a row that can move it did. A frame that moves no line is given the index made before. */
const handoffIndexOf = carriedFold<TranscriptRowModel, HandoffCarry, HandoffIndex>({
  make: emptyCarry,
  rewind(state, from) {
    for (let at = from; at < state.rows.length; at += 1) state.touched.add(state.rows[at].turnKey);
    while ((state.places.at(-1)?.at ?? -1) >= from) {
      const { at, turnKey } = state.places.pop() as HandoffCarry['places'][number];
      if (turnKey === undefined) {
        state.waits.delete(at);
        state.changedWaits.add(at);
        continue;
      }
      state.turns.get(turnKey)?.rounds.pop();
      state.changedTurns.add(turnKey);
    }
    state.ledger.rewind(from);
  },
  read(state, rows, from) {
    for (let at = from; at < rows.length; at += 1) {
      const row = rows[at];
      const { turnKey } = row;
      state.touched.add(turnKey);
      state.anchorCame ||= canAnchor(row);
      if (row._tag !== 'ToolActivity') {
        const report = taskReportOf(row);
        if (report) readTaskReport(state, at, report);
        continue;
      }
      const events = handoffsOf(row.items).map(
        (handoff): HandoffEvent => ({ at, sessionId: handoff.sessionId, sendId: handoff.sendId, handoff, turnKey })
      );
      if (events.length === 0) continue;
      for (const event of events) state.ledger.add(event);
      let turn = state.turns.get(turnKey);
      if (!turn) {
        turn = { rounds: [], shown: [], anchor: undefined, anchorTurn: undefined, placed: [] };
        state.turns.set(turnKey, turn);
      }
      turn.rounds.push({ at, events });
      state.places.push({ at, turnKey });
      state.changedTurns.add(turnKey);
    }
    state.rows = rows;
  },
  result(state, rows, held) {
    const { ledger, changedTurns, changedWaits } = state;
    for (const event of ledger.takeChanged()) {
      if (event.turnKey === undefined) changedWaits.add(event.at);
      else changedTurns.add(event.turnKey);
    }
    const anchorAgain = state.turns.size > 0 ? turnsToAnchor(state, rows) : new Set<string>();
    const movedLines = new Set<number>();
    for (const turnKey of new Set([...changedTurns, ...anchorAgain])) {
      const turn = state.turns.get(turnKey);
      if (!turn) continue;
      const before = turn.anchor;
      if (changedTurns.has(turnKey)) {
        turn.shown = turn.rounds.flatMap(({ at, events }): [number, Handoff[]][] => {
          const open = events.flatMap((event) => event.line ?? []);
          return open.length ? [[at, open]] : [];
        });
      }
      if (anchorAgain.has(turnKey)) anchorTurn(state, rows, turnKey, turn);
      if (changedTurns.has(turnKey) || turn.anchor !== before) placeTurn(state, turnKey, turn, movedLines);
      if (turn.rounds.length > 0) continue;
      if (turn.anchorTurn !== undefined) state.anchoredIn.get(turn.anchorTurn)?.delete(turnKey);
      state.turns.delete(turnKey);
    }
    const next = new HandoffPatch(held ?? NO_HANDOFF_INDEX);
    for (const at of movedLines) next.put('lines', at, linesStanding(state, at));
    for (const at of changedWaits) {
      const wait = state.waits.get(at);
      const superseded = wait !== undefined && !ledger.shows(wait);
      const open = wait !== undefined && !superseded;
      next.put('supersededWaits', at, superseded || undefined);
      next.put('waitEnded', at, open ? ledger.endOf(wait) : undefined);
      next.put('waitPrompts', at, (open && ledger.isNewest(wait)) || undefined);
    }
    state.touched.clear();
    changedTurns.clear();
    changedWaits.clear();
    return next.index;
  },
});

/** The hand-off lines `rows[index]` paints (handoffIndexOf): a turn's live
 *  reply, live band or last reply, or a round of a turn with no reply. */
export function handoffLinesAt(rows: readonly TranscriptRowModel[], index: number): Handoff[] {
  return handoffIndexOf(rows).lines.get(index) ?? NO_HANDOFFS;
}

/** The rows of a list that paint hand-off lines (`lines`) and the wait reports a later wait supersedes
 *  (`supersededWaits`), by index: the same object for a list carried on from one whose lines and waits none of its rows
 *  moved. */
export function handoffPlaces(rows: readonly TranscriptRowModel[]): HandoffPlaces {
  return handoffIndexOf(rows);
}

/** The rows whose lines or wait differ between `prior` and `places`, which was made from it; undefined when it was not. */
export function handoffsMovedSince(places: HandoffPlaces, prior: HandoffPlaces): readonly number[] | undefined {
  const made = movedFrom.get(places);
  return made?.prior.deref() === prior ? made.moved : undefined;
}

/** A hand-off line and the open hand-offs it stands for. */
export type HandoffGroup = {
  /** The target and kind: stable while the group's members come and go, so
   *  the line (and the question card under it) is never remounted. */
  key: string;
  handoff: Handoff;
  count: number;
};

/** The lines a block paints: hand-offs to one target collapse into one line
 *  with a count. A line's state (working, waiting for approval, a question)
 *  is read live from its target session while any member is still open; once
 *  every member has ended, the line stays in place with its terminal status.
 *  The data keeps every hand-off with its own send id; only the paint merges. */
export function collapseHandoffs(handoffs: readonly Handoff[]): HandoffGroup[] {
  const groups = new Map<string, HandoffGroup>();
  for (const handoff of handoffs) {
    const key = `${handoff.created ? 'created' : 'send'}:${handoff.sessionId}`;
    const group = groups.get(key);
    if (!group) {
      groups.set(key, { key, handoff, count: 1 });
      continue;
    }
    group.count += 1;
    if (!handoff.ended && group.handoff.ended) {
      group.handoff = { ...handoff, prompt: Boolean(handoff.prompt || group.handoff.prompt) };
    } else {
      if (handoff.prompt && !group.handoff.prompt) group.handoff = { ...group.handoff, prompt: true };
      if (handoff.ended && group.handoff.ended) group.handoff = { ...group.handoff, ended: handoff.ended };
    }
  }
  return [...groups.values()];
}

/** Whether the task report at `rows[index]` paints nothing: a start or
 *  progress, or an older wait report superseded by a later wait in the same
 *  episode. The episode's latest wait stays visible and updates in place when
 *  the session resumes or ends. */
export function taskReportHidden(
  rows: readonly TranscriptRowModel[],
  index: number,
  _waiting?: ReadonlySet<string>
): boolean {
  const report = taskReportOf(rows[index]);
  if (!report || TASK_REPORT_ENDED.has(String(report.status))) return false;
  return !waitingSessionOf(report) || handoffIndexOf(rows).supersededWaits.has(index);
}

/** Terminal status for a visible task-wait report whose session later ended. */
export function taskWaitEndedAt(rows: readonly TranscriptRowModel[], index: number): TerminalTaskStatus | undefined {
  return handoffIndexOf(rows).waitEnded.get(index);
}

/** Whether a visible task-wait report carries its session's pending question card. */
export function taskWaitPromptAt(rows: readonly TranscriptRowModel[], index: number): boolean {
  return handoffIndexOf(rows).waitPrompts.has(index);
}

type Sender = { side: AgentChatSide; speaker: string; source?: string; bot?: boolean; sentIn?: boolean };

/** A schedule's or webhook's result stored before results carried their routine marker: the agent's own Markdown bubble
 *  in a chat (AgentRoutineBody), and a message the conversation find reads. */
export function isLegacyRoutineResult(item: TranscriptItem | undefined): boolean {
  return item?.kind === 'notice' && !item.room && !item.routine && /^(?:⏱|🔗)\s/u.test(String(item.text || ''));
}

/** null: a row that neither groups nor breaks a group (tool rounds, the live
 *  band, turn gaps). */
function rowSender(rows: readonly TranscriptRowModel[], index: number, cardKey?: string): Sender | null {
  const row = rows[index];
  if (!row || row._tag === 'TurnGap' || row._tag === 'Thinking') return null;
  // Tool rounds stay out of a chat; a question card among them is a card
  // between the runs. Only the call holding the live card (`cardKey`,
  // askUserCardKey) is one; any other waiting call paints nothing.
  if (row._tag === 'ToolActivity') {
    const { asked, waiting } = splitAskUser(row.items, cardKey !== undefined, cardKey);
    return asked.length || waiting ? { side: 'aside', speaker: '' } : null;
  }
  // A routine fire's turn opens with its marker row, not a user bubble; a
  // bot's message into this chat is that bot's bubble, not the user's.
  if (row._tag === 'UserMessage') {
    if (chatRoutineTriggerOf(row.item)) return { side: 'aside', speaker: '' };
    const sender = messageSenderOf(row.item);
    if (!sender) return { side: 'user', speaker: '' };
    return sender.agentId
      ? { side: 'agent', speaker: sender.agentId, bot: true }
      : { side: 'user', speaker: '', sentIn: true };
  }
  const item = rowItem(row);
  if (row._tag === 'AssistantPart' && item) {
    if (item.kind === 'assistant') return routineReplyIsQuiet(item) ? null : { side: 'agent', speaker: '' };
    // A schedule's or webhook's result is a routine card under the agent's
    // face, consecutive runs of one routine in one card (routineGroupStart);
    // an old result row without the marker stays a bubble.
    const routine = chatRoutineOf(item);
    if (routine) return { side: 'agent', speaker: '', source: `${routine.kind}:${routine.name}` };
    if (isLegacyRoutineResult(item)) return { side: 'agent', speaker: '' };
    if (item.kind === 'notice' && item.room?.kind === 'speech')
      return { side: 'agent', speaker: item.room.speaker || '' };
    // A member typing is the transient typing bubble (agentTypingLead).
    if (item.kind === 'notice' && item.room?.kind === 'typing') return null;
    // A quiet pass or a task report that paints nothing (a start, a wait its
    // hand-off line shows) neither groups nor breaks a run.
    if (roomPassIsQuiet(item) || taskReportHidden(rows, index)) return null;
    // No turn status in a chat: "Worked for…",
    // compaction (agent mode compacts silently) — none of it shows.
    if (item.kind === 'statusdone' || item.kind === 'turndone') return { side: 'hidden', speaker: '' };
  }
  return { side: 'aside', speaker: '' };
}

function rowTime(row: TranscriptRowModel | undefined): number {
  const at = rowItem(row)?.at;
  return typeof at === 'number' && Number.isFinite(at) && at > 0 ? at : 0;
}

const minuteOf = (at: number) => Math.floor(at / 60_000);

/** Whether the typing bubble at `rows[index]` (the live band, or a room's
 *  typing row) opens its own run under `speaker`'s face and name: it does
 *  unless that agent's words are right above it. */
export function agentTypingLead(
  rows: readonly TranscriptRowModel[],
  index: number,
  speaker: string,
  cardKey?: string
): boolean {
  for (let back = index - 1; back >= 0; back -= 1) {
    const sender = rowSender(rows, back, cardKey);
    if (!sender || sender.side === 'hidden') continue;
    return !(sender.side === 'agent' && sender.speaker === speaker && !sender.source);
  }
  return true;
}

/** Whether `above`, the row turn `turnKey`'s typing bubble would stand under, is
 *  the turn's reply, whole: it stands in the bubble's place and the chat has no
 *  bubble any more. Of the turn's stored messages only the one the core
 *  committed as its last word (`turnFinal`) is; unmarked means unknown and
 *  keeps the bubble. An earlier turn's reply above a turn that opened with no
 *  prompt stands for nothing of this one. */
export function agentReplyStands(above: TranscriptRowModel | undefined, turnKey: string): boolean {
  if (above?._tag !== 'AssistantPart' || above.item.kind !== 'assistant' || above.turnKey !== turnKey) return false;
  return above.live ? !agentReplyUnfinished(above.live, above.item) : above.item.turnFinal === true;
}

/** A live reply part that is not complete yet: still streaming, or with no
 *  text. Until complete the typing bubble stands for it and a chat has no row
 *  of it (use-conversation-rows.ts). */
export function agentReplyUnfinished(live: boolean | undefined, item: TranscriptItem): boolean {
  return (
    Boolean(live) && item.kind === 'assistant' && (Boolean(item.streaming) || String(item.text || '').trim() === '')
  );
}

/** The routine run `rows[index]` belongs to, as the indexes of its card:
 *  every consecutive result of one routine (rows outside the grouping in
 *  between are skipped), oldest first. null for any other row. */
export function routineGroupOf(rows: readonly TranscriptRowModel[], index: number, cardKey?: string): number[] | null {
  const source = rowSender(rows, index, cardKey)?.source;
  if (!source) return null;
  const members = [index];
  for (const step of [-1, 1]) {
    for (let next = index + step; next >= 0 && next < rows.length; next += step) {
      const sender = rowSender(rows, next, cardKey);
      if (!sender || sender.side === 'hidden') continue;
      if (sender.source !== source) break;
      members.push(next);
    }
  }
  return members.sort((a, b) => a - b);
}

/** The chat place of `rows[index]`; null for a row outside the grouping. `historyStart`: no older rows are still to come
 *  over these. While some are, whether the first message held begins a run or a day cannot be told, and it shows neither. */
export function agentChatPlace(
  rows: readonly TranscriptRowModel[],
  index: number,
  { cardKey, historyStart }: { cardKey?: string; historyStart: boolean }
): AgentChatPlace | null {
  const own = rowSender(rows, index, cardKey);
  if (!own) return null;
  const at = rowTime(rows[index]);
  const neighbour = (step: number) => {
    for (let next = index + step; next >= 0 && next < rows.length; next += step) {
      const sender = rowSender(rows, next, cardKey);
      if (sender && sender.side !== 'hidden') return { sender, row: rows[next] };
    }
    return null;
  };
  const together = (row: TranscriptRowModel) => {
    const posted = rowItem(row)?.posted === true || rowItem(rows[index])?.posted === true;
    if (row.turnKey === rows[index].turnKey && !posted) return true;
    const other = rowTime(row);
    return !at || !other || minuteOf(other) === minuteOf(at);
  };
  // Waiting or already taken in by the running turn: being read, it takes no time line off the bubble it stands under.
  const sentMeanwhile = (row: TranscriptRowModel) => Boolean(rowItem(row)?.steer || rowItem(row)?.steered);
  const grouped = (hit: { sender: Sender; row: TranscriptRowModel } | null) =>
    (own.side === 'agent' || own.side === 'user') &&
    !own.sentIn &&
    !hit?.sender.sentIn &&
    hit?.sender.side === own.side &&
    hit.sender.speaker === own.speaker &&
    Boolean(hit.sender.bot) === Boolean(own.bot) &&
    (hit.sender.source ?? '') === (own.source ?? '') &&
    sentMeanwhile(hit.row) === sentMeanwhile(rows[index]) &&
    together(hit.row);
  const newDay = at > 0 && opensLocalDay(at, index, (back) => rowTime(rows[back]), historyStart) === true;
  const above = neighbour(-1);
  const opensRun = above ? !grouped(above) : historyStart;
  const below = neighbour(1);
  const next = below && grouped(below) ? String(below.row.key) : undefined;
  return { ...own, first: newDay || opensRun, last: next === undefined, next, at, newDay };
}
