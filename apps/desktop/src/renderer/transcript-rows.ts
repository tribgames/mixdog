import type { TranscriptItem } from './desktop-types';
import { CarriedFacts, carriedState, keptFrom, noteCarried } from './list-carry';
import type { TurnChangesRef } from './turn-changes-model';
import { completionTone, isTakenOverTurnEnd } from './transcript-primitives';
import { isVisibleTranscriptItem, showsResponseFooter } from './transcript-row';
import { workerOpenOf } from './visualize-card-model';
import { replyEndedAt, type TurnLoop, turnLoopEndOf } from './turn-loop';
import { streamingTextPaints } from './use-transcript-text-reveal';
import {
  historyPositionOf,
  isLiveOnlyTranscriptRow,
  setHistoryPositions,
} from '../../../../packages/protocol-client/src/rows.ts';
// biome-ignore format: @ts-expect-error must precede the specifier
// @ts-expect-error The shared runtime module is plain ESM and has no declaration file.
import { isProcessRestartStatusText, isTranscriptCancelledStatusText } from '../../../../packages/protocol-client/src/shared/tool-execution-contract.mjs';

/** Where the turn end `items` close with is (-1: they close with none): their last item, or the one before it when the
 *  last is the reply that end names (`finalAssistantId`; an end can settle before its reply does). */
export function closingEnd(items: readonly TranscriptItem[]): number {
  const last = items.length - 1;
  const tail = items[last];
  if (tail?.kind === 'turndone') return last;
  const end = items[last - 1];
  const named = end?.kind === 'turndone' && tail?.kind === 'assistant' && end.finalAssistantId != null;
  return named && String(end.finalAssistantId) === String(tail.id) ? last - 1 : -1;
}

export type TranscriptRowModel =
  | {
      _tag: 'TurnGap';
      key: string;
      turnKey: string;
    }
  | {
      _tag: 'UserMessage';
      key: string;
      turnKey: string;
      item: TranscriptItem;
      attachedUser: boolean;
    }
  | {
      _tag: 'AssistantPart';
      key: string;
      turnKey: string;
      item: TranscriptItem;
      completion?: TranscriptItem;
      /** With `completion`: the turn's visible replies in order, what its response footer copies. */
      copyText?: string;
      /** With `completion`: the turn did no tool work (its ends' `toolCount`), so its end reads no "Worked for". */
      toolless?: true;
      active?: boolean;
      live?: boolean;
      /** This row holds the last turndone of a checkpoint: its changed-files card follows. */
      turnChanges?: TurnChangesRef;
      /** The row stands in the turn's work opened over its line (`TurnWork`). */
      inside?: true;
    }
  | {
      /** A stretch of a turn's work behind the one line that tells of it (turn-fold.ts). */
      _tag: 'TurnWork';
      key: string;
      turnKey: string;
      /** The rows of the stretch in order, whichever of them stand outside its line now. */
      rows: readonly TranscriptRowModel[];
      /** The keys of those that show whole under the closed line. */
      shown?: readonly string[];
      open: boolean;
      /** The turn is at work in it: its working line stands here. */
      line?: true;
      /** With `line`: the calls and thoughts it tells of, whether words came after them, and whether they still come. */
      work?: ToolActivityRow;
      over?: true;
      writing?: true;
      /** Once over: the turn's end where the turn ended in it, else how long the turn had worked by then. */
      end?: TranscriptItem;
      ms?: number;
      /** How many calls it made, and whether it held thoughts alone. */
      tools?: number;
      thoughts?: true;
      /** What the runtime sent that woke the turn. */
      woke?: WokenBy;
    }
  | {
      _tag: 'ToolActivity';
      key: string;
      turnKey: string;
      /** The group's calls. */
      items: readonly TranscriptItem[];
      /** All the group holds in the order it happened, its calls and the model's thoughts among them; absent while it
       *  holds calls alone (`groupSteps`). */
      steps?: readonly TranscriptItem[];
      /** A running turn ends in this group: its next call lands here, so the
       *  group does not read finished between two calls (appendLiveTranscriptRows). */
      open?: boolean;
      /** The turn is at work in this group, which opens over its header: `true` while the turn's working line stands in
       *  that header and the band under it shows nothing, `false` while the line stands under the messages that wait. */
      line?: boolean;
      /** Reports of what failed in the background, which stand in a row of their own whatever comes around them. */
      apart?: true;
      /** The row stands in the turn's work opened over its line (`TurnWork`), as its thoughts alone where they are all of it. */
      inside?: true;
      bare?: true;
      /** The work is folded: the row shows only what its calls made for the person. */
      made?: true;
    }
  | {
      _tag: 'Thinking';
      key: string;
      turnKey: string;
      /** false: nothing runs, the row only keeps the band's room (use-conversation-rows.ts `useNextTurnRoom`). */
      active: boolean;
      /** The working line stands in the header of the group the turn is at work in (`line`). */
      hosted?: true;
      /** What the turn does now, for a line of the band's own: the group it ends in, or the text it is writing. */
      work?: ToolActivityRow;
      writing?: true;
      /** The working line stands over the turn's folded work (`TurnWork`): under its words the band keeps its room alone. */
      above?: true;
    }
  | {
      /** The working band's room once no turn runs, at the transcript's live end alone: what the status line of the last
       *  reply (`under`) does not fill of it, or, for a while, all of it under the reports that came after that reply. The
       *  next turn's band takes it, and no reply's height tells whether a row follows it. */
      _tag: 'BandRest';
      key: string;
      turnKey: string;
      under: string;
    }
  | {
      _tag: 'Error';
      key: string;
      turnKey: string;
      item?: TranscriptItem;
      failures: { turnKey: string; item?: TranscriptItem }[];
      turnChanges?: TurnChangesRef;
    };

export type ToolActivityRow = Extract<TranscriptRowModel, { _tag: 'ToolActivity' }>;
export type TurnWorkRow = Extract<TranscriptRowModel, { _tag: 'TurnWork' }>;

/** How many of each kind of report the runtime woke a turn with. */
export interface WokenBy {
  agent: number;
  shell: number;
  other: number;
}

/** Whether anything was said, sent or done after the row at `index`: not where its turn is at work, stopped or ended. */
export function goesOnAfter(rows: readonly TranscriptRowModel[], index: number): boolean {
  for (let at = index + 1; at < rows.length; at += 1) {
    const row = rows[at] as TranscriptRowModel;
    if (row._tag === 'UserMessage' || row._tag === 'ToolActivity') return true;
    if (row._tag === 'AssistantPart' && row.item.kind === 'assistant') return true;
  }
  return false;
}

/** What a tool group holds in the order it happened: its calls, and the model's thoughts among them. */
export const groupSteps = (row: ToolActivityRow): readonly TranscriptItem[] => row.steps ?? row.items;

export const isThought = (item: TranscriptItem | undefined): boolean => item?.kind === 'thought';

function isCompletionTranscriptItem(item: TranscriptItem | undefined): boolean {
  return item?.kind === 'turndone';
}

/** Whether a row shows only conversation a compaction took out of the model
 *  context: rendered dimmed, with no action that would act on model state. */
export function transcriptRowArchived(row: TranscriptRowModel): boolean {
  if (row._tag === 'ToolActivity') return groupSteps(row).every((item) => item?.archived === true);
  if (row._tag === 'UserMessage' || row._tag === 'AssistantPart' || row._tag === 'Error') {
    return row.item?.archived === true;
  }
  return false;
}

function transcriptRowKey(sessionKey: string, item: TranscriptItem | undefined, index: number): string {
  const id = item?.id;
  return id !== undefined && id !== null
    ? `${sessionKey}:${String(id)}`
    : `${sessionKey}:${item?.kind || 'row'}-${index}`;
}

/** Each tool group's key by the ids of the calls it held, so a group keeps its key, and its row its element, as calls join
 *  it at either end: a skill's call is drawn once it is loaded, before the calls drawn since. One pane's projection owns
 *  it, and the calls drawn after a live text use it too: calls move between the two lists. */
interface GroupKeyMemory {
  keys: Map<string, string>;
  /** Ids the settled items hold no more, forgotten at their next projection unless a group takes them up. */
  leaving: Set<string>;
}

const newGroupKeyMemory = (): GroupKeyMemory => ({ keys: new Map(), leaving: new Set() });

/** The ids a step of a group goes by: its own (a card's is its first call's) and each call's of a card. */
function groupIdsOf(item: TranscriptItem | undefined): string[] {
  if (isThought(item) && item?.id != null) return [String(item.id)];
  if (item?.kind !== 'tool') return [];
  const members = Array.isArray(item.toolMembers) ? (item.toolMembers as ({ rowId?: unknown } | null)[]) : [];
  return [item.id, ...members.map((member) => member?.rowId)]
    .filter((id) => id !== undefined && id !== null)
    .map(String);
}

interface TranscriptRowBuilder {
  rows: TranscriptRowModel[];
  currentTurnKey: string;
  previousRowWasUser: boolean;
  /** Tool group keys already used in this projection. */
  toolGroupKeys: Set<string>;
  /** Whether a tool group placed before this builder started carries the key. */
  priorGroupKey?: (key: string) => boolean;
  groupKeyMemory: GroupKeyMemory;
  /** Message row keys this builder placed. */
  rowKeys: Set<string>;
  /** Message row keys placed before this builder started (the settled rows
   *  under a live append). */
  priorRowKey?: (key: string) => boolean;
}

/** Claims `key` for one message row; false when a row already carries it. */
function claimRowKey(builder: TranscriptRowBuilder, key: string): boolean {
  if (builder.rowKeys.has(key) || builder.priorRowKey?.(key)) return false;
  builder.rowKeys.add(key);
  return true;
}

/** pending:${id} and turn:${id} are one submission and share one row identity. */
export function submissionIdentity(turnKey: string): string {
  if (turnKey.startsWith('pending:')) return turnKey.slice('pending:'.length);
  if (turnKey.startsWith('turn:')) return turnKey.slice('turn:'.length);
  return turnKey;
}

function thinkingRowKey(sessionKey: string, turnKey: string): string {
  return `${sessionKey}:thinking:${submissionIdentity(turnKey)}`;
}

// A row model is made once for the item it shows and stands while that item is the same object and holds the same place
// (its key, its turn, what its turn's end folded into it): a projection made again hands the same row on. Each lives as
// long as its item.
/** The gap that opens a turn, by the item (or tool group) whose row follows it. */
const gapRows = new WeakMap<object, TranscriptRowModel>();
const messageRows = new WeakMap<TranscriptItem, TranscriptRowModel>();
const liveRows = new WeakMap<TranscriptItem, TranscriptRowModel>();
const cancelledRows = new WeakMap<TranscriptItem, TranscriptRowModel>();
/** A tool group's row, by its first item. */
const groupRows = new WeakMap<TranscriptItem, TranscriptRowModel>();
/** The same group while a running turn ends in it, by its row. */
const openGroupRows = new WeakMap<TranscriptRowModel, TranscriptRowModel>();

const sameTurnChanges = (left: TurnChangesRef | undefined, right: TurnChangesRef | undefined): boolean =>
  left === right ||
  (left !== undefined &&
    right !== undefined &&
    left.checkpointId === right.checkpointId &&
    left.boundary === right.boundary &&
    left.trailing === right.trailing &&
    left.reclosed === right.reclosed &&
    left.archived === right.archived &&
    left.changes === right.changes);

/** `anchor`: the item (or tool group's first item) whose row begins the turn. */
function beginBuilderTurn(builder: TranscriptRowBuilder, sessionKey: string, turnKey: string, anchor?: object): void {
  if (builder.rows.length > 0 && builder.currentTurnKey && turnKey !== builder.currentTurnKey) {
    const key = `${sessionKey}:gap:${submissionIdentity(turnKey)}`;
    const held = anchor ? gapRows.get(anchor) : undefined;
    const gap: TranscriptRowModel =
      held && held.key === key && held.turnKey === turnKey ? held : { _tag: 'TurnGap', key, turnKey };
    if (anchor && gap !== held) gapRows.set(anchor, gap);
    builder.rows.push(gap);
    builder.previousRowWasUser = false;
  }
  builder.currentTurnKey = turnKey;
}

function pushBuilderItem(
  builder: TranscriptRowBuilder,
  sessionKey: string,
  item: TranscriptItem,
  index: number,
  turnKey: string,
  completion?: TranscriptItem,
  turnChanges?: TurnChangesRef,
  copyText?: string,
  toolless?: true
): void {
  const key = transcriptRowKey(sessionKey, item, index);
  // The row already placed under this key is the one copy (its turn gap too).
  if (!claimRowKey(builder, key)) return;
  beginBuilderTurn(builder, sessionKey, turnKey, item);
  const held = messageRows.get(item);
  if (item.kind === 'user') {
    const attachedUser = builder.previousRowWasUser;
    const row: TranscriptRowModel =
      held?._tag === 'UserMessage' && held.key === key && held.turnKey === turnKey && held.attachedUser === attachedUser
        ? held
        : { _tag: 'UserMessage', key, turnKey, item, attachedUser };
    if (row !== held) messageRows.set(item, row);
    builder.rows.push(row);
    builder.previousRowWasUser = true;
    return;
  }
  let row: TranscriptRowModel;
  if (
    held?._tag === 'AssistantPart' &&
    held.key === key &&
    held.turnKey === turnKey &&
    held.completion === completion &&
    held.copyText === copyText &&
    held.toolless === toolless &&
    sameTurnChanges(held.turnChanges, turnChanges)
  ) {
    row = held;
  } else {
    row = {
      _tag: 'AssistantPart',
      key,
      turnKey,
      item,
      completion,
      ...(copyText !== undefined ? { copyText } : {}),
      ...(toolless ? { toolless } : {}),
      ...(turnChanges ? { turnChanges } : {}),
    };
  }
  if (row !== held) messageRows.set(item, row);
  builder.rows.push(row);
  builder.previousRowWasUser = false;
}

/** The names a background task's report card takes (protocol-client `taskNotificationCard`). */
const REPORT_CARD_NAMES = new Set(['agent', 'shell', 'web_search', 'task']);

/** A background task's report card, or a card a restore merged from reports alone: it stands where the report landed,
 *  which can be after an ended turn's last reply and before that turn's end. The name is read first, so most calls'
 *  arguments are never read. */
export function isTaskReportCard(item: TranscriptItem): boolean {
  if (item.kind !== 'tool') return false;
  if (item.aggregate === true) {
    const members = item.toolMembers;
    return Array.isArray(members) && members.length > 0 && members.every(isTaskReportCard);
  }
  return (
    REPORT_CARD_NAMES.has(String(item.name)) && (item.args as { type?: unknown } | null | undefined)?.type === 'result'
  );
}

const callsOf = (item: TranscriptItem): readonly TranscriptItem[] =>
  item.aggregate === true && Array.isArray(item.toolMembers) && item.toolMembers.length > 0
    ? (item.toolMembers as TranscriptItem[])
    : [item];

/** A report that what ran in the background failed, not that it finished or was stopped. */
function reportsFailure(item: TranscriptItem): boolean {
  if (!isTaskReportCard(item)) return false;
  const status = String((item.args as { status?: unknown }).status ?? '').toLowerCase();
  return (
    /^(?:failed|error|timeout|denied)$/.test(status) ||
    (item.isError === true && !/^(?:cancell?ed|killed)$/.test(status))
  );
}

const reportParts = new WeakMap<TranscriptItem, readonly TranscriptItem[]>();

/** A card of several calls cut around the reports of a failure among them, each an item of its own; any other as it is. */
function failuresApart(item: TranscriptItem): readonly TranscriptItem[] {
  const calls = item.kind === 'tool' ? callsOf(item) : [];
  if (calls.length < 2 || !calls.some(reportsFailure)) return [item];
  const held = reportParts.get(item);
  if (held) return held;
  const runs: TranscriptItem[][] = [];
  for (const call of calls) {
    const last = runs.at(-1);
    if (last && !reportsFailure(call) && !reportsFailure(last[0] as TranscriptItem)) last.push(call);
    else runs.push([call]);
  }
  const parts = runs.map((run, at): TranscriptItem => {
    const [first] = run as [TranscriptItem];
    const id = at === 0 ? item.id : String(first.rowId ?? first.id ?? `${String(item.id)}:${at}`);
    const completedCount = run.reduce((done, call) => done + Number(call.completedCount ?? 0), 0);
    const part: TranscriptItem =
      run.length === 1
        ? { ...first, kind: 'tool', id }
        : { ...item, id, toolMembers: run, count: run.length, completedCount };
    return setHistoryPositions(
      part,
      historyPositionOf(first) ?? historyPositionOf(item),
      historyPositionOf(run.at(-1), 'after') ?? historyPositionOf(item, 'after')
    );
  });
  reportParts.set(item, parts);
  return parts;
}

/** A row of the turn's own work: a visible call, not a background task's report that landed meanwhile, or a thought. */
function isTurnWork(item: TranscriptItem | undefined): boolean {
  if (isThought(item)) return true;
  return item?.kind === 'tool' && isVisibleTranscriptItem(item) && !isTaskReportCard(item);
}

/** Where `rows` end before the report cards that close them, and before the gap that opens their turn when they open
 *  one: a turn's end holds what it holds by the rows before them. */
export function endBeforeTrailingReports(rows: readonly TranscriptRowModel[]): number {
  let end = rows.length;
  while (end > 0) {
    const row = rows[end - 1];
    if (row?._tag !== 'ToolActivity' || !groupSteps(row).every(isTaskReportCard)) break;
    end -= 1;
  }
  const gap = rows[end - 1];
  return end < rows.length && gap?._tag === 'TurnGap' && gap.turnKey === rows[end]?.turnKey ? end - 1 : end;
}

interface PendingToolActivityItem {
  item: TranscriptItem;
  index: number;
  turnKey: string;
}

function toolActivityRowKey(
  builder: TranscriptRowBuilder,
  sessionKey: string,
  pending: readonly PendingToolActivityItem[]
): string {
  const first = pending[0] as PendingToolActivityItem;
  const ids = pending.flatMap(({ item }) => groupIdsOf(item));
  const own = `${transcriptRowKey(sessionKey, first.item, first.index)}:tool-activity`;
  if (ids.length === 0) return own;
  const { keys, leaving } = builder.groupKeyMemory;
  const placed = (candidate: string) =>
    builder.toolGroupKeys.has(candidate) || builder.priorGroupKey?.(candidate) === true;
  let key: string | undefined;
  for (const id of ids) {
    const remembered = keys.get(id);
    // One key per row within a projection, whatever the memory says.
    if (remembered && !placed(remembered)) {
      key = remembered;
      break;
    }
  }
  if (key === undefined) {
    key = own;
    for (let copy = 2; placed(key); copy += 1) key = `${own}:${copy}`;
  }
  for (const id of ids) {
    keys.set(id, key);
    leaving.delete(id);
  }
  return key;
}

function pushToolActivity(
  builder: TranscriptRowBuilder,
  sessionKey: string,
  pending: readonly PendingToolActivityItem[]
): void {
  const parts = pending.flatMap((entry) => {
    const items = failuresApart(entry.item);
    return items.length === 1 ? [entry] : items.map((item) => ({ ...entry, item }));
  });
  for (let from = 0, to = 0; from < parts.length; from = to) {
    const apart = reportsFailure((parts[from] as PendingToolActivityItem).item);
    while (to < parts.length && reportsFailure((parts[to] as PendingToolActivityItem).item) === apart) to += 1;
    pushToolGroup(builder, sessionKey, parts.slice(from, to), apart);
  }
}

function pushToolGroup(
  builder: TranscriptRowBuilder,
  sessionKey: string,
  pending: readonly PendingToolActivityItem[],
  apart: boolean
): void {
  const first = pending[0];
  if (!first) return;
  beginBuilderTurn(builder, sessionKey, first.turnKey, first.item);
  const key = toolActivityRowKey(builder, sessionKey, pending);
  builder.toolGroupKeys.add(key);
  const steps = pending.map(({ item }) => item);
  const row =
    heldGroup(groupRows.get(first.item), key, first.turnKey, steps) ??
    ({ ...groupRow(key, first.turnKey, steps), ...(apart ? { apart } : {}) } as ToolActivityRow);
  groupRows.set(first.item, row);
  builder.rows.push(row);
  builder.previousRowWasUser = false;
}

/** `held` when it is the group of `steps`, item for item. */
function heldGroup(
  held: TranscriptRowModel | undefined,
  key: string,
  turnKey: string,
  steps: readonly TranscriptItem[]
): TranscriptRowModel | undefined {
  if (held?._tag !== 'ToolActivity' || held.key !== key || held.turnKey !== turnKey) return undefined;
  const own = groupSteps(held);
  return own.length === steps.length && steps.every((item, at) => own[at] === item) ? held : undefined;
}

function groupRow(key: string, turnKey: string, steps: readonly TranscriptItem[]): ToolActivityRow {
  const calls = steps.filter((item) => !isThought(item));
  return calls.length === steps.length
    ? { _tag: 'ToolActivity', key, turnKey, items: steps }
    : { _tag: 'ToolActivity', key, turnKey, items: calls, steps };
}

interface SettledTranscriptProjection {
  rows: readonly TranscriptRowModel[];
  currentTurnKey: string;
  previousRowWasUser: boolean;
  itemCount: number;
  /** The settled items close with a successful completion (`closingEnd`)
   *  folded into its assistant row: that row's footer now stands where the
   *  live band was. */
  endsWithFoldedCompletion: boolean;
  /** The settled items close with a successful completion (`closingEnd`),
   *  either folded into its assistant row or standing alone after a tool round. */
  endsWithCompletion: boolean;
  /** The turn the settled items leave open: their last item's, unless they close with a turn's end ('' then, and for
   *  no item). It is not always `currentTurnKey`: a prompt that places no row (a hidden wake kickoff) opens a turn
   *  after the last row's turn has ended. */
  openTurnKey: string;
  /** The turn the settled rows end in when they end with reports an ended turn passed on and nothing followed its end:
   *  the turn opening next opens under it ('' otherwise). */
  afterEndTurnKey: string;
  hasSettledItem(id: unknown): boolean;
  /** Whether a settled message row carries `key`. */
  hasRowKey(key: string): boolean;
  /** Whether a settled tool group carries `key`. */
  hasGroupKey(key: string): boolean;
  groupKeyMemory: GroupKeyMemory;
}

function pushFailureRow(
  builder: TranscriptRowBuilder,
  sessionKey: string,
  turnKey: string,
  item?: TranscriptItem,
  turnChanges?: TurnChangesRef
): void {
  const previous = builder.rows.at(-1);
  if (
    previous?._tag === 'Error' &&
    !(previous.turnChanges && turnChanges && previous.turnChanges.checkpointId !== turnChanges.checkpointId)
  ) {
    previous.failures.push({ turnKey, item });
    builder.rows[builder.rows.length - 1] = {
      ...previous,
      turnKey,
      item,
      ...(turnChanges ? { turnChanges } : {}),
    };
    builder.currentTurnKey = turnKey;
    builder.previousRowWasUser = false;
    return;
  }
  beginBuilderTurn(builder, sessionKey, turnKey);
  builder.rows.push({
    _tag: 'Error',
    key: `${sessionKey}:failed:${turnKey}`,
    turnKey,
    item,
    failures: [{ turnKey, item }],
    ...(turnChanges ? { turnChanges } : {}),
  });
  builder.previousRowWasUser = false;
}

/** A turn end that folds into the reply it closes: a finished one. A turn a message took over did not close its reply; its
 *  end stands where the working band stood, after whatever the turn showed last. */
export function closesReply(item: TranscriptItem): boolean {
  return completionTone(item) === 'complete' && !isTakenOverTurnEnd(item);
}

/** A cancelled prompt's status text reads as a cancelled completion row. */
function pushCancelledPromptRow(
  builder: TranscriptRowBuilder,
  sessionKey: string,
  item: TranscriptItem,
  index: number,
  turnKey: string
): void {
  const key = transcriptRowKey(sessionKey, item, index);
  if (!claimRowKey(builder, key)) return;
  beginBuilderTurn(builder, sessionKey, turnKey, item);
  const held = cancelledRows.get(item);
  let row: TranscriptRowModel;
  if (held && held.key === key && held.turnKey === turnKey) {
    row = held;
  } else {
    row = {
      _tag: 'AssistantPart',
      key,
      turnKey,
      item: {
        ...item,
        kind: 'turndone',
        status: 'cancelled',
        ...(isProcessRestartStatusText(item.text) ? { cause: 'restart' } : {}),
        elapsedMs: 0,
      } as TranscriptItem,
    };
  }
  if (row !== held) cancelledRows.set(item, row);
  builder.rows.push(row);
  builder.previousRowWasUser = false;
}

interface SettledTranscriptInput {
  sessionKey: string;
  items: readonly TranscriptItem[];
  turnKeys: readonly string[];
  failedTurns: ReadonlySet<string>;
}

/** What the items say of one turn that reaches back to a row already placed. */
interface TurnFacts {
  /** The turn's first item. */
  first: number;
  /** Its last visible assistant item: a successful end folds into that row. */
  lastAssistant: number | undefined;
  /** Its ends that read as complete, oldest first. */
  dones: readonly number[];
  /** Its last turndone item (any status): earlier complete ends stay folded. */
  lastEnd: number | undefined;
}

const NO_DONES: readonly number[] = [];
const NO_ROWS: readonly TranscriptRowModel[] = [];
const NO_TURNS: ReadonlySet<string> = new Set();

/** The settled rows of a session's items, carried on from the projection made before.
 *
 *  A projection reads the items from the first one that changed, and places rows from the last point before it where no
 *  tool group was open (a mark). What an item says of rows placed earlier is kept as facts that are undone and folded again
 *  from that item: a turn's end folded into its last reply, the changed-files card of a checkpoint a later end closes again,
 *  a card no longer trailing once a prompt follows it. A row those reach is placed again from its turn's first item. A
 *  failed turn is always placed whole. Every row placed before the mark is the row of the projection before. */
export function createSettledProjector(): { project(input: SettledTranscriptInput): SettledTranscriptProjection } {
  let held: {
    input: SettledTranscriptInput;
    rows: readonly TranscriptRowModel[];
    output: SettledTranscriptProjection;
  } | null = null;
  let version = 0;
  let rowKeys = new Set<string>();
  let toolGroupKeys = new Set<string>();
  let groupKeyMemory = newGroupKeyMemory();
  /** How many settled items carry each id. */
  let itemIds = new Map<unknown, number>();
  /** The marks, oldest first: the item each stands before, the rows placed by then, and the builder's state there. */
  let markItems: number[] = [];
  let markRows: number[] = [];
  let markTurns: string[] = [];
  let markAfterUser: boolean[] = [];
  let turns = new CarriedFacts<string, TurnFacts>();
  /** Per checkpoint, the last end that carries it: where its changed-files card sits. */
  let cardOwners = new CarriedFacts<string, number>();
  /** Per turn, the checkpoint its first prompt names. */
  let promptCheckpoints = new CarriedFacts<string, string>();
  /** Per end that carries a checkpoint, that checkpoint. */
  let endCheckpoints = new CarriedFacts<number, string>();
  /** Those ends, every turn's end, and the visible prompts, in transcript order. */
  let ends: number[] = [];
  let turnEnds: number[] = [];
  let visiblePrompts: number[] = [];

  const forget = () => {
    held = null;
    rowKeys = new Set();
    toolGroupKeys = new Set();
    groupKeyMemory = newGroupKeyMemory();
    itemIds = new Map();
    markItems = [];
    markRows = [];
    markTurns = [];
    markAfterUser = [];
    turns = new CarriedFacts();
    cardOwners = new CarriedFacts();
    promptCheckpoints = new CarriedFacts();
    endCheckpoints = new CarriedFacts();
    ends = [];
    turnEnds = [];
    visiblePrompts = [];
  };
  const countId = (id: unknown, by: 1 | -1) => {
    if (id === undefined || id === null) return;
    const count = (itemIds.get(id) ?? 0) + by;
    if (count > 0) itemIds.set(id, count);
    else itemIds.delete(id);
  };
  /** The last mark at or before item `index`; -1 when there is none. */
  const markBefore = (index: number): number => {
    let low = 0;
    let high = markItems.length;
    while (low < high) {
      const middle = (low + high) >> 1;
      if ((markItems[middle] as number) <= index) low = middle + 1;
      else high = middle;
    }
    return low - 1;
  };

  function project(input: SettledTranscriptInput): SettledTranscriptProjection {
    const { sessionKey, items, turnKeys, failedTurns } = input;
    if (held && held.input.sessionKey !== sessionKey) forget();
    const prior = held;
    if (
      prior &&
      prior.input.items === items &&
      prior.input.turnKeys === turnKeys &&
      prior.input.failedTurns === failedTurns
    ) {
      return prior.output;
    }
    const oldItems = prior?.input.items ?? [];
    const oldKeys = prior?.input.turnKeys ?? [];
    const oldFailed = prior?.input.failedTurns ?? NO_TURNS;
    const keyAt = (index: number) => turnKeys[index] || '';
    // The first item that is another object, or whose turn was renamed (a turn's end renames the items it holds).
    const kept = prior ? Math.min(keptFrom(items, oldItems), keptFrom(turnKeys, oldKeys)) : 0;
    // The first item whose row may differ from the one placed before.
    let dirty = kept;
    const reaches = (index: number) => {
      if (index < dirty) dirty = index;
    };
    const firstOf = (turnKey: string, otherwise: number) => turns.get(turnKey)?.first ?? otherwise;

    // A failed turn's status row sits at its last item or last end: a turn that is failed, was failed, or stops being
    // one is placed again from its first item.
    for (let index = kept; index < oldItems.length; index += 1) {
      const turnKey = oldKeys[index] || '';
      if (oldFailed.has(turnKey)) reaches(firstOf(turnKey, kept));
    }
    if (oldFailed !== failedTurns) {
      for (const turnKey of oldFailed) if (!failedTurns.has(turnKey)) reaches(firstOf(turnKey, kept));
      for (const turnKey of failedTurns) if (!oldFailed.has(turnKey)) reaches(firstOf(turnKey, kept));
    }

    // The facts of the items from `kept` on are undone, then folded from the new ones.
    const turnsBefore = new Map<string, TurnFacts | undefined>();
    const ownersBefore = new Map<string, number | undefined>();
    const promptBefore = visiblePrompts.at(-1) ?? -1;
    const endBefore = turnEnds.at(-1) ?? -1;
    turns.rewind(kept, (turnKey, facts) => {
      if (!turnsBefore.has(turnKey)) turnsBefore.set(turnKey, facts);
    });
    cardOwners.rewind(kept, (checkpointId, owner) => {
      if (!ownersBefore.has(checkpointId)) ownersBefore.set(checkpointId, owner);
    });
    promptCheckpoints.rewind(kept);
    endCheckpoints.rewind(kept);
    while (ends.length > 0 && (ends.at(-1) as number) >= kept) ends.pop();
    while (turnEnds.length > 0 && (turnEnds.at(-1) as number) >= kept) turnEnds.pop();
    while (visiblePrompts.length > 0 && (visiblePrompts.at(-1) as number) >= kept) visiblePrompts.pop();
    for (let index = kept; index < oldItems.length; index += 1) countId(oldItems[index]?.id, -1);
    for (let index = kept; index < items.length; index += 1) {
      const item = items[index];
      const turnKey = keyAt(index);
      countId(item?.id, 1);
      const facts = turns.get(turnKey);
      let next: TurnFacts = facts ?? { first: index, lastAssistant: undefined, dones: NO_DONES, lastEnd: undefined };
      if (item?.kind === 'assistant' && isVisibleTranscriptItem(item)) next = { ...next, lastAssistant: index };
      else if (next.lastAssistant !== undefined && isTurnWork(item)) {
        // A visible tool round after a preamble leaves no trailing reply for turndone to fold back onto; a report that
        // landed meanwhile is none of the turn's work.
        next = { ...next, lastAssistant: undefined };
      } else if (item?.kind === 'turndone') {
        next = closesReply(item)
          ? { ...next, dones: [...next.dones, index], lastEnd: index }
          : { ...next, lastEnd: index };
      }
      if (next !== facts) {
        if (!turnsBefore.has(turnKey)) turnsBefore.set(turnKey, facts);
        turns.set(index, turnKey, next);
      }
      if (failedTurns.has(turnKey)) reaches(next.first);
      if (item?.kind === 'user') {
        // A turndone names its checkpoint, else its turn's prompt does (`checkpointId ?? id`).
        const id = item.checkpointId ?? item.id;
        if (!promptCheckpoints.has(turnKey) && id !== undefined && id !== null && id !== '') {
          promptCheckpoints.set(index, turnKey, String(id));
        }
        if (isVisibleTranscriptItem(item) && !isTranscriptCancelledStatusText(item.text)) visiblePrompts.push(index);
      }
      if (item?.kind === 'turndone') {
        turnEnds.push(index);
        // Archived turns keep their card in place (Undo/Reapply disabled) so compaction never unmounts older cards.
        const checkpointId =
          typeof item.checkpointId === 'string' && item.checkpointId
            ? item.checkpointId
            : promptCheckpoints.get(turnKey);
        if (checkpointId) {
          if (!ownersBefore.has(checkpointId)) ownersBefore.set(checkpointId, cardOwners.get(checkpointId));
          cardOwners.set(index, checkpointId, index);
          endCheckpoints.set(index, index, checkpointId);
          ends.push(index);
        }
      }
    }
    // A turn's end folds into its last reply, and moves there when the reply or the ends change.
    for (const [turnKey, before] of turnsBefore) {
      const after = turns.get(turnKey);
      const was = before?.dones ?? NO_DONES;
      const now = after?.dones ?? NO_DONES;
      const sameEnds = was.length === now.length && was.every((index, at) => index === now[at]);
      const replyMoved = before?.lastAssistant !== after?.lastAssistant && (was.length > 0 || now.length > 0);
      const lastEndMoved = before?.lastEnd !== after?.lastEnd && (was.length > 0 || now.length > 0);
      // An end among the items read again may be another object in the same place: the reply shows it.
      const endRead = (was.at(-1) ?? -1) >= kept || (now.at(-1) ?? -1) >= kept;
      if (!sameEnds || replyMoved || lastEndMoved || endRead) {
        reaches(Math.min(before?.first ?? kept, after?.first ?? kept));
      }
    }
    // One changed-files card per checkpoint, at the LAST turndone carrying it (a completion wake can close the same
    // checkpoint again): the end that had it, and the one that has it now, are placed again.
    for (const [checkpointId, before] of ownersBefore) {
      const after = cardOwners.get(checkpointId);
      if (before === after) continue;
      if (before !== undefined && before < kept) reaches(firstOf(keyAt(before), before));
      if (after !== undefined && after < kept) reaches(firstOf(keyAt(after), after));
    }
    // A card trails on the transcript's last turn end: the end that was last, and the one that is now.
    const lastEnd = turnEnds.at(-1) ?? -1;
    if (lastEnd !== endBefore) {
      for (const end of [endBefore, lastEnd]) {
        const checkpointId = endCheckpoints.get(end);
        if (end >= 0 && end < kept && checkpointId !== undefined && cardOwners.get(checkpointId) === end) {
          reaches(firstOf(keyAt(end), end));
        }
      }
    }
    // And only while no visible prompt follows it: the cards between the last prompt before and the last one now.
    const lastPrompt = visiblePrompts.at(-1) ?? -1;
    if (lastPrompt !== promptBefore) {
      const low = Math.min(lastPrompt, promptBefore);
      const high = Math.max(lastPrompt, promptBefore);
      for (let at = ends.length - 1; at >= 0 && (ends[at] as number) > low; at -= 1) {
        const end = ends[at] as number;
        if (end <= high && end < kept && cardOwners.get(endCheckpoints.get(end) as string) === end) {
          reaches(firstOf(keyAt(end), end));
        }
      }
    }

    const failed = (turnKey: string) => failedTurns.has(turnKey);
    // The mark the rows are placed from: every failed turn among the items after it begins after it.
    let mark = prior ? markBefore(dirty) : -1;
    for (let scanned = kept; mark >= 0 && failedTurns.size > 0; ) {
      const start = markItems[mark] as number;
      let lowest = start;
      for (let index = start; index < scanned; index += 1) {
        if (failed(keyAt(index))) lowest = Math.min(lowest, firstOf(keyAt(index), index));
      }
      if (lowest >= start) break;
      scanned = start;
      mark = markBefore(lowest);
    }
    const from = mark >= 0 ? (markItems[mark] as number) : 0;
    const rowsKept = mark >= 0 ? (markRows[mark] as number) : 0;
    const priorRows = prior?.rows ?? NO_ROWS;
    for (let at = rowsKept; at < priorRows.length; at += 1) {
      const row = priorRows[at] as TranscriptRowModel;
      if (row._tag === 'ToolActivity') toolGroupKeys.delete(row.key);
      else if (row._tag === 'UserMessage' || row._tag === 'AssistantPart') rowKeys.delete(row.key);
    }
    if (mark < 0) {
      // Nothing is kept: the key sets hold no row.
      rowKeys.clear();
      toolGroupKeys.clear();
    }
    markItems.length = mark + 1;
    markRows.length = mark + 1;
    markTurns.length = mark + 1;
    markAfterUser.length = mark + 1;
    for (const id of groupKeyMemory.leaving) groupKeyMemory.keys.delete(id);
    const builder: TranscriptRowBuilder = {
      rows: priorRows.slice(0, rowsKept),
      currentTurnKey: mark >= 0 ? (markTurns[mark] as string) : '',
      previousRowWasUser: mark >= 0 ? (markAfterUser[mark] as boolean) : false,
      toolGroupKeys,
      groupKeyMemory,
      rowKeys,
    };

    // Each failed turn's last item and last completion marker.
    const lastItemByTurn = new Map<string, number>();
    const lastCompletionByTurn = new Map<string, number>();
    if (failedTurns.size > 0) {
      for (let index = from; index < items.length; index += 1) {
        const turnKey = keyAt(index);
        if (!failed(turnKey)) continue;
        lastItemByTurn.set(turnKey, index);
        if (isCompletionTranscriptItem(items[index])) lastCompletionByTurn.set(turnKey, index);
      }
    }
    /** A successful turn's "Thought for …" completion belongs to the assistant row it closes, not to a row of its own;
     *  earlier superseded completions in the same turn stay folded even when the final completion follows a tool round. */
    const folded = (item: TranscriptItem | undefined, index: number, turnKey: string): boolean => {
      if (item?.kind !== 'turndone' || failed(turnKey) || !closesReply(item)) return false;
      const facts = turns.get(turnKey);
      if (!facts) return false;
      return facts.lastAssistant !== undefined || facts.lastEnd !== index;
    };
    const cardAt = (index: number): TurnChangesRef | undefined => {
      const checkpointId = endCheckpoints.get(index);
      if (checkpointId === undefined || cardOwners.get(checkpointId) !== index) return undefined;
      const id = items[index]?.id;
      const trailing = index === lastEnd && index > lastPrompt;
      // An earlier end closed the same checkpoint (a completion wake closes it again): the card stood there already.
      let reclosed = false;
      for (let at = ends.length - 1; trailing && !reclosed && at >= 0 && (ends[at] as number) > lastPrompt; at -= 1) {
        const end = ends[at] as number;
        reclosed = end < index && endCheckpoints.get(end) === checkpointId;
      }
      const endChanges = items[index]?.changes;
      return {
        checkpointId,
        boundary: id !== undefined && id !== null ? String(id) : `${checkpointId}:${index}`,
        trailing,
        ...(reclosed ? { reclosed } : {}),
        ...(items[index]?.archived === true ? { archived: true } : {}),
        ...(endChanges && typeof endChanges === 'object' && Array.isArray(endChanges.files)
          ? { changes: endChanges }
          : {}),
      };
    };
    /** The completion a reply row closes with, and the card that rides on the row with it. */
    const closing = (index: number, turnKey: string) => {
      const facts = failed(turnKey) ? undefined : turns.get(turnKey);
      if (!facts || facts.lastAssistant !== index || facts.dones.length === 0) return null;
      const finalDone = facts.dones.at(-1) as number;
      if (facts.lastEnd !== finalDone) return null;
      let card: TurnChangesRef | undefined;
      for (let at = facts.dones.length - 1; at >= 0 && !card; at -= 1) card = cardAt(facts.dones[at] as number);
      const replies: string[] = [];
      let workShown = false;
      let thought = false;
      for (let at = facts.first; at <= index; at += 1) {
        const reply = items[at];
        if (keyAt(at) !== turnKey) continue;
        if (reply?.kind === 'assistant' && isVisibleTranscriptItem(reply)) replies.push(String(reply.text || ''));
        else if (isThought(reply)) thought = true;
        else if (isTurnWork(reply)) workShown = true;
      }
      // The run's own count of the cards it showed (the core's `toolCount` on its end) holds the calls before a steer and
      // those a history page has not loaded, as its `thoughtShown` does the thoughts; only an end stored without it is read
      // from the rows shown.
      const counts = facts.dones
        .map((at) => items[at]?.toolCount)
        .filter((count): count is number => typeof count === 'number' && Number.isFinite(count));
      const worked =
        thought ||
        facts.dones.some((at) => items[at]?.thoughtShown === true) ||
        (counts.length > 0 ? counts.some((count) => count > 0) : workShown) ||
        (card?.changes?.files.length ?? 0) > 0;
      return {
        completion: items[finalDone],
        card,
        copyText: replies.join('\n\n'),
        ...(worked ? {} : { toolless: true as const }),
      };
    };
    let pendingToolActivity: PendingToolActivityItem[] = [];
    // Each failed turn's last row placed so far: the fallback failure row's item.
    const lastShownByTurn = new Map<string, TranscriptItem>();
    const pushContentItem = (item: TranscriptItem, index: number, turnKey: string) => {
      const closed = closing(index, turnKey);
      pushBuilderItem(
        builder,
        sessionKey,
        item,
        index,
        turnKey,
        closed?.completion,
        closed ? closed.card : cardAt(index),
        closed?.copyText,
        closed?.toolless
      );
      if (failed(turnKey)) lastShownByTurn.set(turnKey, item);
    };
    const flushToolActivity = () => {
      pushToolActivity(builder, sessionKey, pendingToolActivity);
      pendingToolActivity = [];
    };
    /** The turn the reports a turn's end passed on stand under when nothing after that end is theirs to join. */
    let afterEndKey = '';
    // Reports alone still open at an end that placed no row are none of the ended turn's work: they belong with what
    // follows the end (the wake they started), under its gap. A prompt after the end opens a turn of its own below them.
    const passReportsOn = (index: number, turnKey: string) => {
      if (pendingToolActivity[0]?.turnKey !== turnKey) return;
      if (!pendingToolActivity.every(({ item }) => isTaskReportCard(item))) return;
      const next = items[index + 1];
      if (next && keyAt(index + 1) === turnKey) return;
      const joins = next !== undefined && !(next.kind === 'user' && isVisibleTranscriptItem(next));
      const key = joins ? keyAt(index + 1) : `${turnKey}:after-end`;
      if (!joins) afterEndKey = key;
      pendingToolActivity = pendingToolActivity.map((pending) => ({ ...pending, turnKey: key }));
    };
    const placeItem = (item: TranscriptItem, index: number, turnKey: string) => {
      if (failed(turnKey) && isCompletionTranscriptItem(item)) {
        // One status row per failed turn, at its last completion marker.
        if (index === lastCompletionByTurn.get(turnKey)) {
          flushToolActivity();
          pushFailureRow(builder, sessionKey, turnKey, item, cardAt(index));
        }
        return;
      }
      if (folded(item, index, turnKey)) {
        passReportsOn(index, turnKey);
        return;
      }
      if (item?.kind === 'user' && isTranscriptCancelledStatusText(item.text)) {
        flushToolActivity();
        pushCancelledPromptRow(builder, sessionKey, item, index, turnKey);
        return;
      }
      if (!isVisibleTranscriptItem(item)) return;
      if (item.kind === 'tool' || isThought(item)) {
        if (pendingToolActivity.length > 0 && pendingToolActivity[0]?.turnKey !== turnKey) {
          flushToolActivity();
        }
        pendingToolActivity.push({ item, index, turnKey });
        if (failed(turnKey)) lastShownByTurn.set(turnKey, item);
        return;
      }
      flushToolActivity();
      pushContentItem(item, index, turnKey);
    };
    // Another session's open has no row of its own: the card it adds to an earlier turn is drawn from a new list of rows.
    let workerOpens = false;
    for (let index = from; index < items.length; index += 1) {
      // A mark: no group is open, and the last row is not a status row a later failure joins.
      if (
        pendingToolActivity.length === 0 &&
        builder.rows.at(-1)?._tag !== 'Error' &&
        (markItems.length === 0 || builder.rows.length > (markRows.at(-1) as number))
      ) {
        markItems.push(index);
        markRows.push(builder.rows.length);
        markTurns.push(builder.currentTurnKey);
        markAfterUser.push(builder.previousRowWasUser);
      }
      const item = items[index] as TranscriptItem;
      const turnKey = keyAt(index);
      if (workerOpenOf(item)) workerOpens = true;
      placeItem(item, index, turnKey);
      // A turn that failed without ever emitting a completion marker still owes
      // the reader one status row where it ends, whatever its last item shows.
      if (failed(turnKey) && !lastCompletionByTurn.has(turnKey) && index === lastItemByTurn.get(turnKey)) {
        flushToolActivity();
        pushFailureRow(builder, sessionKey, turnKey, lastShownByTurn.get(turnKey));
      }
    }
    flushToolActivity();
    groupKeyMemory.leaving = new Set(oldItems.slice(kept).flatMap(groupIdsOf));
    for (const item of items.slice(kept)) for (const id of groupIdsOf(item)) groupKeyMemory.leaving.delete(id);

    // The rows placed again that are the rows held leave the list as it was.
    let unchanged = prior !== null && !workerOpens && builder.rows.length === priorRows.length;
    for (let at = rowsKept; unchanged && at < priorRows.length; at += 1) unchanged = builder.rows[at] === priorRows[at];
    const rows = unchanged ? priorRows : builder.rows;
    if (prior && !unchanged) noteCarried(rows, priorRows, rowsKept);
    version += 1;
    const made = version;
    let ownIds: Set<unknown> | null = null;
    let ownKeys: Set<string> | null = null;
    let ownGroupKeys: Set<string> | null = null;
    const last = closingEnd(items);
    const lastItem = last >= 0 ? items[last] : undefined;
    const lastTurnKey = last >= 0 ? keyAt(last) : '';
    const output: SettledTranscriptProjection = {
      rows,
      currentTurnKey: builder.currentTurnKey,
      previousRowWasUser: builder.previousRowWasUser,
      itemCount: items.length,
      endsWithFoldedCompletion: last >= 0 && folded(lastItem, last, lastTurnKey),
      endsWithCompletion: last >= 0 && lastItem?.kind === 'turndone' && !failed(lastTurnKey) && closesReply(lastItem),
      openTurnKey: last < 0 && items.length > 0 ? keyAt(items.length - 1) : '',
      afterEndTurnKey: afterEndKey && builder.rows.at(-1)?.turnKey === afterEndKey ? afterEndKey : '',
      // The projector's own sets answer for its newest projection; an older one still read answers from its own rows.
      hasSettledItem(id) {
        if (id === undefined || id === null) return false;
        if (made === version) return itemIds.has(id);
        ownIds ??= new Set(items.map((item) => item?.id));
        return ownIds.has(id);
      },
      hasRowKey(key) {
        if (made === version) return rowKeys.has(key);
        ownKeys ??= new Set(
          rows.flatMap((row) => (row._tag === 'UserMessage' || row._tag === 'AssistantPart' ? [row.key] : []))
        );
        return ownKeys.has(key);
      },
      hasGroupKey(key) {
        if (made === version) return toolGroupKeys.has(key);
        ownGroupKeys ??= new Set(rows.flatMap((row) => (row._tag === 'ToolActivity' ? [row.key] : [])));
        return ownGroupKeys.has(key);
      },
      groupKeyMemory,
    };
    held = { input, rows, output };
    return output;
  }
  return { project };
}

/** The settled rows of `items`, placed from nothing. */
export function projectSettledTranscriptRows(input: SettledTranscriptInput): SettledTranscriptProjection {
  return createSettledProjector().project(input);
}

/** Per-tick half: pending prompts, the live tail, the messages sent while the
 *  turn runs, and the thinking row are appended onto the memoized settled rows
 *  without mutating them. */
export function appendLiveTranscriptRows({
  sessionKey,
  settled,
  pendingItems = [],
  steerItems = [],
  liveItem,
  liveThought,
  callsAfterLive = [],
  afterLiveTurnKeys,
  thinking = false,
  room = false,
  rest = false,
  restUnderReports = false,
  written = false,
  opening = false,
  closing = false,
  turnRunning = false,
  hostsLine,
  bandTaken,
  prior,
}: {
  /** What runs has settled no row yet after a turn's end: its band and its arriving reply open a turn of their own
   *  instead of reopening the ended turn, whose footer and cards stand. */
  opening?: boolean;
  /** The ended turn's last reply is still being drawn, its band under it: the row its end has of its own (a stop, a
   *  failure) waits, and takes the band's place once the band goes. */
  closing?: boolean;
  /** The rows this made last: a row that is the same again is that row, and the list says how many of its leading rows
   *  are the ones `prior` holds. */
  prior?: readonly TranscriptRowModel[];
  sessionKey: string;
  settled: SettledTranscriptProjection;
  pendingItems?: readonly TranscriptItem[];
  /** Sent while the turn runs, not read yet: user bubbles after the live
   *  output, where their durable rows land once the model reads them. */
  steerItems?: readonly TranscriptItem[];
  liveItem?: TranscriptItem | null;
  /** The thought the model is at: the last step of the work so far, over the text it may already be writing. */
  liveThought?: TranscriptItem | null;
  /** The calls the live reply announced after its text, left out of `settled`: they follow it, as they will settle. */
  callsAfterLive?: readonly TranscriptItem[];
  /** The turn key each of `callsAfterLive` settles under, by index. */
  afterLiveTurnKeys?: readonly string[];
  thinking?: boolean;
  /** Nothing runs, and the band's row keeps its room for what is on its way (`useNextTurnRoom`). */
  room?: boolean;
  /** The rows reach the live end of a coding transcript: what a reply's status line leaves of the band's room stays under
   *  it. */
  rest?: boolean;
  /** The band's room stays under the reports that came after the reply too (`useNextTurnRoom`). */
  restUnderReports?: boolean;
  /** The reply over the band is written, and its last words or what closes its turn are still to be drawn. */
  written?: boolean;
  /** The session reports a running turn: the tool group it ends in stays open. */
  turnRunning?: boolean;
  /** Whether the turn's working line can stand in the header of the group the turn is at work in. */
  hostsLine?: (group: ToolActivityRow) => boolean;
  /** Whether the row the band would stand under has its place already: a band that shows nothing is no row. */
  bandTaken?: (above: TranscriptRowModel | undefined, turnKey: string) => boolean;
}): TranscriptRowModel[] {
  const builder: TranscriptRowBuilder = {
    rows: settled.rows.slice(),
    currentTurnKey: settled.currentTurnKey,
    previousRowWasUser: settled.previousRowWasUser,
    toolGroupKeys: new Set(),
    priorGroupKey: (key) => settled.hasGroupKey(key),
    groupKeyMemory: settled.groupKeyMemory,
    rowKeys: new Set(),
    priorRowKey: (key) => settled.hasRowKey(key),
  };
  const itemCount = settled.itemCount;
  const waits = closing && endsTurnAlone(builder.rows.at(-1)) ? builder.rows.length - 1 : -1;
  if (waits >= 0) builder.rows.pop();
  const settledCount = builder.rows.length;
  // Read of every frame's settled rows, so the next is carried on from it, whether or not a band is shown now.
  const settledRuns = settledRunsOf(settled.rows);
  pendingItems.forEach((item, index) => {
    pushBuilderItem(builder, sessionKey, item, itemCount + index, `pending:${String(item.id ?? index)}`);
  });

  // The live rows are the open turn's: a pending prompt's, else the one the settled items leave open, else (they close
  // with an end still winding down) the last row's.
  const openTurnKey = pendingItems.length > 0 ? '' : settled.openTurnKey;
  // A turn opening after reports its end passed on opens under them: they are what woke it.
  const openingKey = (pendingItems.length === 0 && settled.afterEndTurnKey) || `${sessionKey}:active`;
  const activeTurnKey = (!opening && (openTurnKey || builder.currentTurnKey)) || openingKey;
  // The calls a text announced come before the thought that follows them; any other thought was had before the text.
  const thoughtLast = callsAfterLive.some(isVisibleTranscriptItem);
  const thoughtIndex = itemCount + pendingItems.length + callsAfterLive.length;
  const thinks = liveThought && !settled.hasSettledItem(liveThought.id) ? liveThought : null;
  const joined =
    thinks && !thoughtLast ? pushLiveThought(builder, sessionKey, thinks, thoughtIndex, activeTurnKey) : -1;
  if (liveItem) pushLiveAssistantRow(builder, sessionKey, settled, liveItem, activeTurnKey);
  // The calls group as they will settle; anything else that came after them (a steered prompt, a notice, the turn's end)
  // keeps a row of its own, under the turn it will settle in.
  let calls: PendingToolActivityItem[] = [];
  let shown = 0;
  callsAfterLive.forEach((item, at) => {
    if (!isVisibleTranscriptItem(item)) return;
    const index = itemCount + pendingItems.length + shown;
    shown += 1;
    if (item.kind === 'tool' || isThought(item)) {
      calls.push({ item, index, turnKey: activeTurnKey });
      return;
    }
    pushToolActivity(builder, sessionKey, calls);
    calls = [];
    pushBuilderItem(builder, sessionKey, item, index, afterLiveTurnKeys?.[at] ?? activeTurnKey);
  });
  if (thinks && thoughtLast) calls.push({ item: thinks, index: thoughtIndex, turnKey: activeTurnKey });
  pushToolActivity(builder, sessionKey, calls);

  // Unread prompts are not output of the running turn.
  const opened = turnRunning && (!opening || thinks) ? openTailToolActivity(builder.rows) : -1;
  const work = builder.rows[opened] as ToolActivityRow | undefined;
  // Under a group that began with the reports that woke the turn, the line stands in the room kept for it.
  const hosts = thinking && work !== undefined && isTurnWork(groupSteps(work)[0]) && hostsLine?.(work) === true;
  // Messages that wait stand under the turn's work, and the line goes on under them.
  const hosted = hosts && steerItems.length === 0;
  if (hosts) builder.rows[opened] = lineRowOf(work, hosted);
  const tail = builder.rows.at(-1);
  const writing = tail?._tag === 'AssistantPart' && (tail.live === true || written);
  steerItems.forEach((item, index) => {
    pushBuilderItem(
      builder,
      sessionKey,
      item,
      itemCount + pendingItems.length + index,
      `pending:${String(item.id ?? index)}`
    );
  });
  const optimisticSubmission = pendingItems.some(
    (item) => item?.kind === 'user' && item.pending === true && !settled.hasSettledItem(item.id)
  );
  const bandTurnKey = steerItems.length ? builder.currentTurnKey : activeTurnKey;
  if ((thinking || optimisticSubmission || room) && !bandTaken?.(builder.rows.at(-1), bandTurnKey)) {
    pushThinkingRow(
      builder,
      sessionKey,
      bandTurnKey,
      {
        active: thinking || optimisticSubmission,
        ...(hosted ? { hosted } : {}),
        ...(work && !hosted ? { work } : {}),
        ...(writing ? { writing } : {}),
      },
      prior?.at(-1),
      steerItems.length && opening
        ? builder.currentTurnKey
        : runTurnKey(builder.rows, settledRuns, settledCount, activeTurnKey)
    );
  } else if (rest) {
    pushBandRest(builder.rows, restUnderReports, prior?.at(-1));
  }
  settledUnder.set(builder.rows, { rows: settled.rows, opened, joined, waits });
  const under = prior ? settledUnder.get(prior) : undefined;
  if (prior && under) {
    // The settled rows both lists begin with, less the group either shows open, or with the thought under way, in place of
    // its settled row and the end either leaves out.
    let kept = Math.min(keptFrom(settled.rows, under.rows), settled.rows.length, under.rows.length);
    for (const at of [opened, under.opened, joined, under.joined, waits, under.waits]) {
      if (at >= 0 && at < kept && builder.rows[at] !== prior[at]) kept = at;
    }
    noteCarried(builder.rows, prior, kept);
  }
  return builder.rows;
}

/** The settled rows a live list was appended to, the row it shows open, the one the thought under way joined and the end
 *  it leaves out (-1: none), by the list. */
const settledUnder = new WeakMap<
  readonly TranscriptRowModel[],
  { rows: readonly TranscriptRowModel[]; opened: number; joined: number; waits: number }
>();

/** The group a thought under way joined, by the group's row. */
const thinkingGroupRows = new WeakMap<TranscriptRowModel, ToolActivityRow>();

/** Puts the thought under way where it will settle: in the group of the turn's work it follows (returned by its place), or
 *  in one of its own (-1). */
function pushLiveThought(
  builder: TranscriptRowBuilder,
  sessionKey: string,
  thought: TranscriptItem,
  index: number,
  turnKey: string
): number {
  const at = builder.rows.length - 1;
  const group = builder.rows[at];
  if (group?._tag !== 'ToolActivity' || group.turnKey !== turnKey || group.apart) {
    pushToolActivity(builder, sessionKey, [{ item: thought, index, turnKey }]);
    return -1;
  }
  const steps = [...groupSteps(group), thought];
  const held = heldGroup(thinkingGroupRows.get(group), group.key, turnKey, steps) as ToolActivityRow | undefined;
  const row = held ?? groupRow(group.key, turnKey, steps);
  thinkingGroupRows.set(group, row);
  builder.groupKeyMemory.keys.set(String(thought.id), group.key);
  builder.rows[at] = row;
  return at;
}

/** The group the turn is at work in, by its row (`line`). */
const lineRows = new WeakMap<ToolActivityRow, ToolActivityRow>();
function lineRowOf(group: ToolActivityRow, line: boolean): ToolActivityRow {
  let row = lineRows.get(group);
  if (row?.line !== line) {
    row = { ...group, line };
    lineRows.set(group, row);
  }
  return row;
}

/** A turn's end in a row of its own, not folded into its reply. */
function endsTurnAlone(row: TranscriptRowModel | undefined): boolean {
  return row?._tag === 'Error' || (row?._tag === 'AssistantPart' && row.item.kind === 'turndone');
}

function pushLiveAssistantRow(
  builder: TranscriptRowBuilder,
  sessionKey: string,
  settled: SettledTranscriptProjection,
  liveItem: TranscriptItem,
  activeTurnKey: string
): void {
  const alreadySettled = liveItem.id != null && settled.hasSettledItem(liveItem.id);
  const paintsNothing =
    liveItem.kind === 'assistant' && Boolean(liveItem.streaming) && !streamingTextPaints(String(liveItem.text || ''));
  const key = transcriptRowKey(sessionKey, liveItem, settled.itemCount);
  if (alreadySettled || paintsNothing || !claimRowKey(builder, key)) return;
  beginBuilderTurn(builder, sessionKey, activeTurnKey, liveItem);
  const held = liveRows.get(liveItem);
  const row: TranscriptRowModel =
    held && held.key === key && held.turnKey === activeTurnKey
      ? held
      : { _tag: 'AssistantPart', key, turnKey: activeTurnKey, item: liveItem, active: true, live: true };
  if (row !== held) liveRows.set(liveItem, row);
  builder.rows.push(row);
  builder.previousRowWasUser = false;
}

/** Of the settled rows: where each run of rows of one turn begins, and, per turn, the turn the run it is of began under,
 *  as its newest message says. */
const settledRunsOf = carriedState<TranscriptRowModel, { starts: number[]; began: CarriedFacts<string, string> }>({
  make: () => ({ starts: [], began: new CarriedFacts() }),
  rewind(state, from) {
    while ((state.starts.at(-1) ?? -1) >= from) state.starts.pop();
    state.began.rewind(from);
  },
  read(state, rows, from) {
    for (let at = from; at < rows.length; at += 1) {
      const row = rows[at] as TranscriptRowModel;
      if (at === 0 || rows[at - 1]?.turnKey !== row.turnKey) state.starts.push(at);
      if (at === 0 || row._tag !== 'UserMessage') continue;
      const before = row.item.steered ? rows[(state.starts.at(-1) as number) - 1] : undefined;
      state.began.set(at, row.turnKey, before ? (state.began.get(before.turnKey) ?? before.turnKey) : row.turnKey);
    }
  },
});

/** The turn the run began under: a message it took mid-run opens a turn of its own, the run goes on under the first.
 *  `settled`: the runs of the settled rows, the first `count` of which `rows` begins with. */
function runTurnKey(
  rows: readonly TranscriptRowModel[],
  { starts, began }: ReturnType<typeof settledRunsOf>,
  count: number,
  turnKey: string
): string {
  let key = turnKey;
  for (let index = rows.length - 1; index >= count && index > 0; index -= 1) {
    const row = rows[index] as TranscriptRowModel;
    if (row.turnKey !== key || row._tag !== 'UserMessage') continue;
    if (!row.item.steered) return key;
    let at = index - 1;
    while (at >= count && rows[at]?.turnKey === key) at -= 1;
    if (at < count && rows[at]?.turnKey === key) at = (starts.findLast((start) => start <= at) as number) - 1;
    const before = rows[at];
    if (!before) return key;
    key = before.turnKey;
  }
  return began.get(key) ?? key;
}

/** The session's own band, where `last`, the row that ends a list, is one. */
export function standingBand(sessionKey: string, last: TranscriptRowModel | undefined): TranscriptRowModel | undefined {
  return last?._tag === 'Thinking' && last.key.startsWith(`${sessionKey}:thinking:`) ? last : undefined;
}

/** `held`: the row that ended the list made before. */
function pushThinkingRow(
  builder: TranscriptRowBuilder,
  sessionKey: string,
  turnKey: string,
  shows: Pick<Extract<TranscriptRowModel, { _tag: 'Thinking' }>, 'active' | 'hosted' | 'work' | 'writing'>,
  held?: TranscriptRowModel,
  /** The running turn the band stands for: its identity while messages queue under it and leave. */
  keyTurn = turnKey
): void {
  beginBuilderTurn(builder, sessionKey, turnKey);
  // A band that stood in the list before is the same row for as long as one is shown: the turn it stands for is renamed
  // by its end, and passes to the turn that follows with no pause.
  const key = standingBand(sessionKey, held)?.key ?? thinkingRowKey(sessionKey, keyTurn);
  builder.rows.push(
    held?._tag === 'Thinking' &&
      held.key === key &&
      held.turnKey === turnKey &&
      held.active === shows.active &&
      held.hosted === shows.hosted &&
      held.work === shows.work &&
      held.writing === shows.writing
      ? held
      : { _tag: 'Thinking', key, turnKey, ...shows }
  );
  builder.previousRowWasUser = false;
}

const bandRestKey = (above: string): string => `${above}:band-rest`;

/** Whether `last`, the row that ended a list of the session's, is the band's room kept under reports. */
export function restsUnderReports(sessionKey: string, last: TranscriptRowModel | undefined): boolean {
  return last?._tag === 'BandRest' && last.key.startsWith(`${sessionKey}:`) && last.key !== bandRestKey(last.under);
}

/** `held`: the row that ended the list made before. The rest is keyed by the row above it: one that comes between takes its
 *  room, and it opens again under that one. */
export function pushBandRest(rows: TranscriptRowModel[], underReports: boolean, held?: TranscriptRowModel): void {
  const reply = rows[endBeforeTrailingReports(rows) - 1];
  const above = rows.at(-1);
  if (!above || reply?._tag !== 'AssistantPart' || !showsResponseFooter(reply.item, reply.completion)) return;
  if (above !== reply && !underReports) return;
  const { turnKey } = above;
  const key = bandRestKey(above.key);
  const under = reply.key;
  rows.push(
    held?._tag === 'BandRest' && held.key === key && held.turnKey === turnKey && held.under === under
      ? held
      : { _tag: 'BandRest', key, turnKey, under }
  );
}

/** Shows the tool group a running turn ends in as open; the row it replaced, or -1. */
function openTailToolActivity(rows: TranscriptRowModel[]): number {
  let tail = rows.length - 1;
  while (tail >= 0) {
    const row = rows[tail];
    if (row?._tag !== 'AssistantPart' || row.live || !isLiveOnlyTranscriptRow(row.item)) break;
    tail -= 1;
  }
  const row = rows[tail];
  if (row?._tag !== 'ToolActivity' || row.apart) return -1;
  let open = openGroupRows.get(row);
  if (!open) {
    open = { ...row, open: true };
    openGroupRows.set(row, open);
  }
  rows[tail] = open;
  return tail;
}

const TURN_CHROME_KINDS = new Set(['user', 'turndone', 'statusdone', 'notice', 'thought']);

/** Whether the turn produced assistant or tool output before it ended — a
 *  retry then continues from that output instead of resubmitting the prompt.
 *  Another session's open arriving among its rows is none of its output. */
export function turnSampledOutput(
  items: readonly TranscriptItem[],
  turnKeys: readonly string[],
  turnKey: string
): boolean {
  for (let index = 0; index < items.length; index += 1) {
    if ((turnKeys[index] || '') !== turnKey) continue;
    const item = items[index];
    if (!TURN_CHROME_KINDS.has(String(item?.kind || '')) && !workerOpenOf(item)) return true;
  }
  return false;
}

/** The user prompt that opened a turn — the retry action resubmits it. */
export function turnPromptText(items: readonly TranscriptItem[], turnKeys: readonly string[], turnKey: string): string {
  for (let index = 0; index < items.length; index += 1) {
    if ((turnKeys[index] || '') !== turnKey) continue;
    const item = items[index];
    if (item?.kind !== 'user') continue;
    const text = String(item.text ?? '').trim();
    if (text) return text;
  }
  return '';
}

const stamp = (value: unknown): number =>
  typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0;

/** Whether a row shows the user an item: the gap between turns and the working band show none. */
function rowShowsItem(row: TranscriptRowModel): boolean {
  if (row._tag === 'UserMessage' || row._tag === 'AssistantPart') return isVisibleTranscriptItem(row.item);
  if (row._tag === 'ToolActivity') return groupSteps(row).some((item) => isVisibleTranscriptItem(item));
  return row._tag === 'Error';
}

export interface DayDividerContext {
  /** The rows begin with the conversation's first message: no older history lies above them unloaded. */
  historyStart: boolean;
  /** A row the transcript paints nothing for (a task report its hand-off line already shows). */
  hidden?: (index: number) => boolean;
  /** The transcript's turn loops: a reply closing a loop that settled after it is dated by the settlement. */
  loop?: TurnLoop;
}

const localDay = (at: number) => new Date(at).toDateString();

/** The instant a message is dated by, the one its meta line shows: a prompt's send time (a prompt waiting for its row,
 *  its submit time), a reply's end as its footer shows it (replyEndedAt). 0 for a row that is no message, or a message
 *  with no time: a reply streams before the core stamps it and has no day until then, so nothing above the lines being
 *  read changes as the clock passes midnight. */
function messageDatedAt(row: TranscriptRowModel, loop: TurnLoop | undefined): number {
  if (row._tag === 'UserMessage') return stamp(row.item.at) || stamp(row.item.submittedAt);
  if (row._tag !== 'AssistantPart' || row.item.kind !== 'assistant') return 0;
  return replyEndedAt(row.item, row.completion, loop && turnLoopEndOf(loop, row.completion));
}

/** The date shown above `rows[index]`: the message's time when its local day is not the day of the last dated message
 *  shown before it, or when it is the conversation's first dated message; 0 for none. Rows with no time of their own
 *  (tool rounds, undated records) say nothing of the day and are passed over. Undefined while it cannot be told: no
 *  dated message before it is loaded yet, or a settled reply has no time yet. */
export function transcriptDayDividerAt(
  rows: readonly TranscriptRowModel[],
  index: number,
  { historyStart, hidden, loop }: DayDividerContext
): number | undefined {
  const row = rows[index];
  if (row?._tag !== 'UserMessage' && !(row?._tag === 'AssistantPart' && row.item.kind === 'assistant')) return 0;
  const at = messageDatedAt(row, loop);
  if (!at) return row._tag === 'UserMessage' ? 0 : undefined;
  for (let back = index - 1; back >= 0; back -= 1) {
    const before = rows[back] as TranscriptRowModel;
    if (!rowShowsItem(before) || hidden?.(back)) continue;
    const dated = messageDatedAt(before, loop);
    if (dated) return localDay(dated) === localDay(at) ? 0 : at;
  }
  return historyStart ? at : undefined;
}
