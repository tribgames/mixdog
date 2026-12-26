import type { ReplyStyle } from '../shared/reply-style';
import { type Handoff, handoffLinesAt, handoffPlaces, taskReportIsQuiet } from './agent-chat-place';
import { holdsAskUser, toolCallsOf } from './ask-user-record';
import type { TranscriptItem } from './desktop-types';
import { CarriedFacts, carriedFirsts, carriedState, keptFrom, noteCarried, sharedPrefix } from './list-carry';
import { completionTone, timeMs } from './transcript-primitives';
import {
  groupSteps,
  isTaskReportCard,
  isThought,
  pushBandRest,
  type ToolActivityRow,
  type TranscriptRowModel,
  type TurnWorkRow,
  type WokenBy,
} from './transcript-rows';
import { desktopToolActivityCategory, flattenedToolActivityItems } from './transcript-tool-core';
import { visualizeCardCalls } from './visualize-card-model';
import { callsMade, leavesCards } from './working-line';

type Row = TranscriptRowModel;
type Rows = readonly Row[];

// The rows of a turn with its work behind one line. A run (a prompt, or what the runtime woke the model with, to the next)
// is cut into stretches by what always stands outside: the person's messages and the words that answer them, questions,
// errors. The line of a stretch takes the place of its rows; what they made for the person and the newest words stand under it.

const inRun = (row: Row | undefined): boolean =>
  row?._tag === 'UserMessage' && Boolean(row.item.steered || row.item.steer);

const beginsRun = (rows: Rows, at: number): boolean =>
  at === 0 || (rows[at]?._tag === 'TurnGap' && !inRun(rows[at + 1]));

/** The note that a session the conversation handed work to is over, and did not fail. */
function isReportNotice(item: TranscriptItem): boolean {
  const record = item.kind === 'notice' ? (item.routine as { kind?: unknown; status?: unknown } | null) : null;
  return record?.kind === 'task' && (record.status === 'completed' || record.status === 'cancelled');
}

const isReport = (item: TranscriptItem): boolean => isTaskReportCard(item) || isReportNotice(item);

/** A reply with no word for the person: an agent the runtime woke may end with a lone full stop. */
const wordless = (row: Row): boolean => row._tag === 'AssistantPart' && String(row.item.text ?? '').trim() === '.';

function countReports(items: readonly TranscriptItem[], into: WokenBy): void {
  for (const { kind, name, args } of items) {
    const ended = (args as { status?: unknown } | null)?.status !== 'check-in';
    if (kind === 'notice' || (name === 'agent' && ended)) into.agent += 1;
    else if (name === 'shell' && ended) into.shell += 1;
    else into.other += 1;
  }
}

/** The key of the row a drawn row was made of. */
const madeOf = new WeakMap<Row, string>();
const sourceOf = (row: Row): string => madeOf.get(row) ?? row.key;
const cutRows = new WeakMap<ToolActivityRow, readonly ToolActivityRow[]>();
const openRows = new WeakMap<Row, { bare: boolean; rows: Rows }>();
const madeRows = new WeakMap<ToolActivityRow, ToolActivityRow>();

/** `row` cut into the runs of its steps that `apart` tells apart: the first keeps the row's key. */
function cut(row: ToolActivityRow, apart: (step: TranscriptItem) => unknown): readonly ToolActivityRow[] {
  const runs: TranscriptItem[][] = [];
  let last: unknown;
  for (const step of groupSteps(row)) {
    const kind = apart(step);
    if (runs.length > 0 && kind !== undefined && kind === last) runs.at(-1)?.push(step);
    else runs.push([step]);
    last = kind;
  }
  if (runs.length < 2) return [row];
  const { steps: _steps, open, line: _line, ...own } = row;
  return runs.map((steps, at) => {
    const calls = steps.filter((step) => !isThought(step));
    const part: ToolActivityRow = {
      ...own,
      key: at === 0 ? row.key : `${row.key}~${String(steps[0]?.id ?? at)}`,
      items: calls.length === steps.length ? steps : calls,
      ...(calls.length === steps.length ? {} : { steps }),
      ...(open && at === runs.length - 1 ? { open } : {}),
    };
    madeOf.set(part, sourceOf(row));
    return part;
  });
}

/** A tool row with each question it holds in a row of its own. */
function questionsApart(row: ToolActivityRow): readonly ToolActivityRow[] {
  if (!row.items.some(holdsAskUser)) return [row];
  let parts = cutRows.get(row);
  if (!parts) {
    parts = cut(row, (step) => (holdsAskUser(step) ? undefined : 'work'));
    cutRows.set(row, parts);
  }
  return parts;
}

/** A row of the stretch as it stands once its line is open: each thought by itself between the calls. */
function openedRows(row: Row, bare: boolean): Rows {
  const held = openRows.get(row);
  if (held?.bare === bare) return held.rows;
  let rows: Rows = [row];
  if (row._tag === 'ToolActivity') {
    rows = cut(row, (step) => (isThought(step) ? undefined : 'calls')).map((part) => {
      const inside: ToolActivityRow = { ...part, inside: true, ...(bare ? { bare } : {}) };
      madeOf.set(inside, sourceOf(part));
      return inside;
    });
  } else if (row._tag === 'AssistantPart') rows = [{ ...row, inside: true }];
  openRows.set(row, { bare, rows });
  return rows;
}

/** Whether a row stands in the work opened under a turn's line. */
export const isInside = (row: Row | undefined): boolean => row !== undefined && 'inside' in row && row.inside === true;

/** A row of calls, which stand with the words, the thought or the report they came from. */
const isCalls = (row: Row | undefined): row is ToolActivityRow =>
  row?._tag === 'ToolActivity' && !stepsOf(row).every((step) => isThought(step) || isReport(step));

/** Whether an opened row stands right under what led to it. */
export const followsWithin = (row: Row, before: Row | undefined): boolean =>
  isInside(row) && isCalls(row) && isInside(before) && !isCalls(before);

export type WorkSign = 'say' | 'think' | 'reply' | 'read' | 'search' | 'edit' | 'run' | 'web' | 'use';

const SIGNS: Readonly<Record<string, WorkSign>> = {
  Read: 'read',
  Load: 'read',
  Office: 'read',
  Search: 'search',
  Explore: 'search',
  Memory: 'search',
  Patch: 'edit',
  Shell: 'run',
  Terminal: 'run',
  Git: 'run',
  Agent: 'reply',
  Task: 'reply',
  Browser: 'web',
  'Web Research': 'web',
};

/** What an opened row that begins a stretch tells of, `next` being the row under it: words are known by the calls they
 *  led to. */
export function workSign(row: Row, next: Row | undefined): WorkSign {
  const steps = stepsOf(row);
  if (steps.length > 0 && steps.every(isReport)) return 'reply';
  if (row._tag === 'ToolActivity' && steps.every(isThought)) return 'think';
  const calls = isCalls(row) ? row : next;
  if (!isCalls(calls) || !isInside(calls)) return 'say';
  const kinds = flattenedToolActivityItems(calls.items).map(({ name, args }) =>
    desktopToolActivityCategory(name, args)
  );
  return kinds.includes('Patch') ? 'edit' : (SIGNS[kinds[0] ?? ''] ?? 'use');
}

function madeRow(row: ToolActivityRow): ToolActivityRow {
  let made = madeRows.get(row);
  if (!made) {
    made = { ...row, made: true };
    madeOf.set(made, sourceOf(row));
    madeRows.set(row, made);
  }
  return made;
}

const endedAt = (item: TranscriptItem | undefined): number => timeMs(item?.completedAt ?? item?.at ?? item?.startedAt);
// A report begins as it comes, whenever the work it tells of began.
const beganAt = (item: TranscriptItem): number =>
  toolCallsOf(item).every(isReport) ? endedAt(item) : timeMs(item.startedAt ?? item.at);
const itemsOf = (row: Row): readonly TranscriptItem[] => {
  if (row._tag === 'ToolActivity') return groupSteps(row);
  return 'item' in row && row.item ? [row.item] : [];
};
/** The same, each call of a card that holds several by itself. */
const stepsOf = (row: Row): readonly TranscriptItem[] => itemsOf(row).flatMap(toolCallsOf);
const rowEnd = (row: Row): number => Math.max(0, ...flattenedToolActivityItems(itemsOf(row)).map(endedAt));
/** When the first of `rows` that tells it began; 0 when none does. */
const beginOf = (rows: Rows): number => {
  for (const row of rows) for (const item of itemsOf(row)) if (beganAt(item)) return beganAt(item);
  return 0;
};
/** When what comes after `parts[index]` began. */
function beginAfter(parts: readonly Part[], index: number): number {
  for (let at = index + 1; at < parts.length; at += 1) {
    const { row, entries = [] } = parts[at] as Part;
    const began = beginOf(row ? [row] : entries.map((entry) => entry.row));
    if (began) return began;
  }
  return 0;
}

/** `kept`: a row that stands outside the line without ending its stretch. */
type Entry = { row: Row; does: 'work' | 'text' | 'kept' | 'aside' };
type Part = { entries: Entry[]; row?: undefined } | { entries?: undefined; row: Row; divides: boolean };

export interface TurnFoldInput {
  style: ReplyStyle;
  /** What the reader opened or shut, by the keys of the rows behind the line. */
  chosen: ReadonlyMap<string, boolean>;
  /** The reader is at something above the end: what he sees of the last turn stays until he is back. */
  waits: boolean;
  /** The rows reach the conversation's live end (`BandRest`). */
  rest?: boolean;
}

const isReportEntry = ({ row, does }: Entry): boolean => does === 'work' && stepsOf(row).every(isReport);

/** What the rows of a run say of it. */
function readRun(run: Rows) {
  const parts: Part[] = [];
  let entries: Entry[] | null = null;
  // A message of the person was read, and the words that come next answer it.
  let answers = false;
  let end: TranscriptItem | undefined;
  let stopped = false;
  let prompted = false;
  const outside = (row: Row, divides = false) => {
    entries = null;
    parts.push({ row, divides });
  };
  const behind = (row: Row, does: Entry['does']) => {
    if (!entries) {
      entries = [];
      parts.push({ entries });
    }
    entries.push({ row, does });
  };
  for (const row of run) {
    if (row._tag === 'UserMessage') {
      const read = Boolean(row.item.steered);
      if (!inRun(row)) prompted = true;
      answers ||= read;
      outside(row, read);
    } else if (row._tag === 'Error') {
      end ??= row.item;
      stopped = true;
      outside(row);
    } else if (row._tag === 'ToolActivity') {
      if (end || (row.apart && !entries)) outside(row);
      else if (row.apart) behind(row, 'kept');
      else
        for (const part of questionsApart(row)) {
          if (part.items.some(holdsAskUser)) outside(part, true);
          else behind(part, 'work');
        }
    } else if (row._tag !== 'AssistantPart') outside(row);
    else if (row.item.kind === 'assistant') {
      if (end) outside(row);
      else if (answers) {
        answers = false;
        outside(row, true);
      } else behind(row, 'text');
      end ??= row.completion;
    } else if (row.item.kind === 'turndone') {
      end = row.item;
      stopped = completionTone(row.item) !== 'complete';
      outside(row);
    } else if (!end && isReportNotice(row.item)) behind(row, 'work');
    else if (entries && !end)
      behind(row, row.item.kind === 'notice' && !taskReportIsQuiet(row.item.routine) ? 'kept' : 'aside');
    else outside(row);
  }
  return { parts, end, stopped, prompted };
}

const endRows = new WeakMap<Row, Row>();
/** The row a finished turn ends in, where a line over its work says how long that took. */
function endRow(row: Row): Row {
  if (row._tag !== 'AssistantPart' || row.toolless) return row;
  if (!row.completion && (row.item.kind !== 'turndone' || completionTone(row.item) !== 'complete')) return row;
  let own = endRows.get(row);
  if (!own) {
    own = { ...row, toolless: true };
    endRows.set(row, own);
  }
  return own;
}

/** Whether the calls of `row` opened something its turn shows as a card at its end. */
const opensCard = (row: Row): boolean => row._tag === 'ToolActivity' && visualizeCardCalls(row.items).length > 0;

const cardRows = new WeakMap<Row, Row>();
/** The row of a reply with no word for the person, its text left out, where the cards of its turn stand under it. */
function cardRow(row: Row, run: Rows): Row | undefined {
  if (row._tag !== 'AssistantPart' || !(row.turnChanges || (row.completion && run.some(opensCard)))) return undefined;
  let own = cardRows.get(row);
  if (!own) {
    own = { ...row, item: { ...row.item, text: '' } };
    cardRows.set(row, own);
  }
  return own;
}

/** The replies `rows[index]` stands with: those of its turn from the last line over its work on, else all of them. */
export function repliesWith(rows: Rows, index: number): readonly TranscriptItem[] {
  const replies: TranscriptItem[] = [];
  for (let at = index; at >= 0 && rows[at]?._tag !== 'TurnWork'; at -= 1) {
    const row = rows[at] as Row;
    if (row._tag !== 'AssistantPart' || row.turnKey !== rows[index]?.turnKey) continue;
    if (row.item.kind === 'assistant' && (at === index || !row.inside)) replies.push(row.item);
  }
  return replies.reverse();
}

const copiedRows = new WeakMap<Row, Row & { copyText: string }>();
/** The row that ends a turn's replies, with what it is copied and quoted by: the words that stand with it. */
function copiedRow(rows: Rows, index: number): Row {
  const row = rows[index] as Row;
  if (row._tag !== 'AssistantPart' || row.copyText === undefined) return row;
  const copyText = repliesWith(rows, index)
    .map((item) => String(item.text || ''))
    .filter(Boolean)
    .join('\n\n');
  if (copyText === row.copyText) return row;
  let own = copiedRows.get(row);
  if (own?.copyText !== copyText) {
    own = { ...row, copyText };
    copiedRows.set(row, own);
  }
  return own;
}

/** Whether something of the run is for the person whatever its words: a question, an error, a notice, what it made. */
const keepsForPerson = (parts: readonly Part[]): boolean =>
  parts.some((part) =>
    part.row
      ? part.divides ||
        part.row._tag === 'Error' ||
        part.row._tag === 'ToolActivity' ||
        (part.row._tag === 'AssistantPart' && (part.row.item.kind === 'notice' || Boolean(part.row.turnChanges)))
      : part.entries.some(
          ({ row, does }) =>
            does === 'kept' ||
            (row._tag === 'ToolActivity' && (leavesCards(row.items) || opensCard(row))) ||
            (row._tag === 'AssistantPart' && Boolean(row.turnChanges))
        )
  );

/** What woke a turn no one prompted: the reports its first work begins with. */
function wokenBy(first: readonly Entry[] | undefined): WokenBy | undefined {
  const woke: WokenBy = { agent: 0, shell: 0, other: 0 };
  for (const { row, does } of first ?? []) {
    const items = does === 'work' ? stepsOf(row) : [];
    const calls = items.findIndex((item) => !isReport(item));
    countReports(calls < 0 ? items : items.slice(0, calls), woke);
    if (calls >= 0 || does !== 'work') break;
  }
  return woke.agent + woke.shell + woke.other > 0 ? woke : undefined;
}

const sameWoke = (a: WokenBy | undefined, b: WokenBy | undefined): boolean =>
  a === b || (a !== undefined && b !== undefined && a.agent === b.agent && a.shell === b.shell && a.other === b.other);

const sameKeys = (a: readonly string[] = [], b: readonly string[] = []): boolean =>
  a.length === b.length && a.every((key, at) => key === b[at]);

function sameWork(a: TurnWorkRow, b: TurnWorkRow): boolean {
  return (
    a.turnKey === b.turnKey &&
    a.open === b.open &&
    a.line === b.line &&
    a.work === b.work &&
    a.over === b.over &&
    a.writing === b.writing &&
    a.end === b.end &&
    a.ms === b.ms &&
    a.tools === b.tools &&
    a.thoughts === b.thoughts &&
    sameKeys(a.shown, b.shown) &&
    sameWoke(a.woke, b.woke) &&
    a.rows.length === b.rows.length &&
    a.rows.every((row, at) => row === b.rows[at])
  );
}

function foldRun(
  run: Rows,
  {
    style,
    chosen,
    stays,
    held,
  }: Pick<TurnFoldInput, 'style' | 'chosen'> & {
    /** The keys of the rows the reader has before him, where they stay. */
    stays: ReadonlySet<string>;
    /** The rows shown before, by key. */
    held: ReadonlyMap<string, Row>;
  }
): { rows: Row[]; end?: TranscriptItem; silent?: boolean } {
  const { parts, end, stopped, prompted } = readRun(run);
  const band = run.at(-1);
  // The turn's end is still to come: it works, or its band stands for what is on its way.
  const goesOn = !end && band?._tag === 'Thinking';
  const live = goesOn && band.active;
  const stretches = parts.filter((part) => part.entries?.some(({ does }) => does === 'work'));
  const last = parts.findLastIndex((part) => part.entries);
  const after = parts.slice(last + 1).flatMap((part) => (part.row && part.divides ? [part.row] : []));
  const lastOpen = last >= 0 && after.every((row) => row._tag === 'AssistantPart');
  // The words that answer a message stand outside; the work before them goes on until other work comes after them.
  const answer = lastOpen ? after.at(-1) : undefined;
  const woke = prompted ? undefined : wokenBy(parts.find((part) => part.entries)?.entries);
  const isWord = ({ row, does }: Entry) => does === 'text' && (prompted || !wordless(row));
  const lastWords = parts.flatMap((part) => part.entries ?? []).findLast(({ does }) => does === 'text');
  const seen = stretches.some((part) => part.entries && stays.has(`${part.entries[0]?.row.key}:work`));
  if (woke && !live && !stopped && !seen && !(lastWords && isWord(lastWords)) && !keepsForPerson(parts)) {
    // Nothing for the person came of what woke the turn. A message of his that waits stands on.
    const waiting = run.findIndex((row, at) => row._tag === 'TurnGap' && inRun(run[at + 1]));
    const rest = waiting >= 0 ? run.slice(waiting) : run.filter((row) => row._tag === 'Thinking');
    return { rows: [...rest], silent: true, ...(end ? { end } : {}) };
  }

  const out: Row[] = [];
  let lineStands = false;
  // The time the turn waited for the person's answers, which its clock leaves out.
  let waited = 0;
  for (const [index, part] of parts.entries()) {
    if (part.row) {
      out.push(stretches.length > 0 && lastOpen ? endRow(part.row) : part.row);
      if (part.divides && part.row._tag === 'ToolActivity')
        waited += Math.max(0, rowEnd(part.row) - beginOf([part.row]));
      continue;
    }
    const { entries } = part;
    const isLast = index === last && lastOpen;
    const working = live && isLast;
    // A report that comes under the words waits unseen: the turn may end before it takes that up.
    const waiting = goesOn && isLast ? entries.slice(entries.findLastIndex(({ does }) => does === 'text') + 1) : [];
    const unseen = new Set(waiting.length < entries.length && waiting.every(isReportEntry) ? waiting : []);
    if (!entries.some((entry) => entry.does === 'work' && !unseen.has(entry))) {
      for (const entry of entries) {
        const { row, does } = entry;
        const shows = does === 'text' && !isWord(entry) ? cardRow(row, run) : row;
        if (shows && !unseen.has(entry)) out.push(shows);
      }
      continue;
    }
    lineStands ||= working;
    const key = `${entries[0]?.row.key}:work`;
    const open =
      entries.map(({ row }) => chosen.get(row.key)).find((said) => said !== undefined) ?? (stopped && isLast);
    const steps = entries.flatMap(({ row, does }) => (does === 'work' ? itemsOf(row) : []));
    const thoughts = steps.every(isThought);
    // With the answer alone chosen the words stand until the turn does work of its own.
    const shows =
      !live || style === 'concise' || entries.every((entry) => entry.does !== 'work' || isReportEntry(entry));
    const newest = isLast && shows && !answer ? entries.findLast(isWord)?.row : undefined;
    const stands = (entry: Entry) =>
      entry.does === 'kept' || (isWord(entry) && (entry.row === newest || stays.has(entry.row.key)));
    const shown = open ? [] : entries.filter(stands);
    const tail = entries.findLast(({ does }) => does !== 'kept');
    const trailing = isLast && tail?.does === 'text' ? tail.row : undefined;
    const work = entries.findLast(({ row }) => row._tag === 'ToolActivity')?.row as ToolActivityRow | undefined;
    const own: TurnWorkRow = {
      _tag: 'TurnWork',
      key,
      turnKey: entries[0]?.row.turnKey ?? '',
      rows: entries.map(({ row }) => row),
      open,
      ...(shown.length > 0 ? { shown: shown.map(({ row }) => row.key) } : {}),
      ...(thoughts ? { thoughts } : {}),
      ...(woke && part === stretches[0] ? { woke } : {}),
    };
    if (working) {
      own.line = true;
      if (work) own.work = work;
      const said = answer ?? (tail?.does === 'text' ? tail.row : undefined);
      if (said) own.over = true;
      if (said?._tag === 'AssistantPart' && said.live) own.writing = true;
    } else {
      own.tools = entries.reduce(
        (sum, { row }) => sum + (row._tag === 'ToolActivity' ? callsMade(row.items).length : 0),
        0
      );
      const alone = stretches.length === 1 && !parts.some((other) => other.row && other.divides);
      if (alone && end) own.tools = Math.max(own.tools, Number(end.toolCount) || 0);
      if (isLast && end?.kind === 'turndone') own.end = end;
      else {
        const from = beginOf(run);
        const to = Math.max(beginAfter(parts, index), ...entries.map(({ row }) => rowEnd(row)));
        if (from && to - waited > from) own.ms = to - waited - from;
      }
    }
    const was = held.get(key);
    out.push(was?._tag === 'TurnWork' && sameWork(was, own) ? was : own);
    for (const entry of entries) {
      const { row, does } = entry;
      if (does === 'text' && !isWord(entry)) {
        const cards = cardRow(row, run);
        if (cards) out.push(cards);
        continue;
      }
      if (open && row !== trailing) out.push(...openedRows(row, thoughts));
      else if (does === 'kept') out.push(row);
      else if (does === 'text' && (open || stands(entry))) out.push(endRow(row));
      else if (row._tag === 'ToolActivity' && leavesCards(row.items)) out.push(madeRow(row));
    }
  }
  if (lineStands && band?._tag === 'Thinking') {
    out.pop();
    const over = out.at(-1);
    // Under words the reply's own end line takes the band's place in time; under the line alone nothing will.
    if (over?._tag === 'AssistantPart' && !over.inside) {
      const was = held.get(band.key);
      out.push(
        was?._tag === 'Thinking' && was.above && was.turnKey === band.turnKey
          ? was
          : { _tag: 'Thinking', key: band.key, turnKey: band.turnKey, active: true, above: true }
      );
    }
  }
  // An end whose reply says nothing to the person has no row to stand in.
  const silent = !prompted && lastWords !== undefined && !isWord(lastWords);
  const rows = out.map((_, index) => copiedRow(out, index));
  return { rows, ...(end ? { end } : {}), ...(silent ? { silent } : {}) };
}

interface Folded {
  rows: Rows;
  style: ReplyStyle;
  chosen: ReadonlyMap<string, boolean>;
  out: Rows;
  /** Each run: the key it begins with, where that is among the rows and among those shown, its turn's end, and whether it
   *  left no row. */
  runs: { key: string; from: number; at: number; end?: TranscriptItem; silent?: boolean }[];
  /** The key of the first run in which rows stay for a reader above the end. */
  stayFrom?: string;
}

const NO_KEYS: ReadonlySet<string> = new Set();

/** Folds a pane's rows, carried on from the ones it folded before: the runs before the first row that changed stand. */
export function createTurnFolder() {
  let prior: Folded | null = null;
  return (rows: Rows, { style, chosen, waits, rest = false }: TurnFoldInput): Rows => {
    if (style === 'full') {
      prior = null;
      return rows;
    }
    const was = prior?.style === style && prior.chosen === chosen ? prior : null;
    const kept = was ? keptFrom(rows, was.rows) : 0;
    const runs = was ? [...was.runs] : [];
    let stayFrom = was?.stayFrom === undefined ? -1 : runs.findLastIndex(({ key }) => key === was.stayFrom);
    // The last run is read again whatever changed, and a run's beginning is told by the two rows it begins with.
    let first = Math.max(
      0,
      runs.findLastIndex((run) => run.from + 2 <= kept)
    );
    if (runs.length > 0) first = Math.min(first, runs.length - 1, stayFrom >= 0 ? stayFrom : runs.length - 1);
    if (!waits) stayFrom = -1;
    else if (was && stayFrom < 0) stayFrom = runs.length - 1;
    const stayKey = runs[stayFrom]?.key;
    const before = was && runs[first] ? was.out.slice(runs[first]?.at) : (prior?.out ?? []);
    const held = new Map(before.map((row) => [row.key, row]));
    const stays =
      waits && was
        ? new Set(
            was.out
              .slice(runs[stayFrom]?.at ?? 0)
              .flatMap((row) =>
                row._tag === 'TurnWork' || (row._tag === 'AssistantPart' && !row.inside) ? [row.key] : []
              )
          )
        : NO_KEYS;
    let from = runs[first]?.from ?? 0;
    const out = was ? was.out.slice(0, runs[first]?.at ?? 0) : [];
    const carried = out.length;
    runs.length = Math.min(runs.length, first);
    while (from < rows.length) {
      let to = from + 1;
      while (to < rows.length && !beginsRun(rows, to)) to += 1;
      const at = out.length;
      const { rows: shown, ...said } = foldRun(rows.slice(from, to), { style, chosen, stays, held });
      out.push(...shown);
      runs.push({ key: (rows[from] as Row).key, from, at, ...said });
      from = to;
    }
    // What the reply shown last leaves of the band's room stays under it, though rows that fold came after it.
    const rested = out.at(-1)?._tag === 'BandRest';
    if (rested) out.pop();
    if (rows.at(-1)?._tag === 'BandRest' || (rest && out.at(-1)?._tag !== 'Thinking'))
      pushBandRest(out, rested, prior?.out.at(-1));
    const same = was ? sharedPrefix(out, was.out, carried) : 0;
    const shown = was && same === out.length && same === was.out.length ? was.out : out;
    if (was) noteCarried(shown, was.out, same);
    wholes.set(shown, rows);
    silences.set(shown, silentEnds(runs, silences.get(was?.out ?? shown)));
    prior = { rows, style, chosen, out: shown, runs, ...(stayKey === undefined ? {} : { stayFrom: stayKey }) };
    return shown;
  };
}

/** The rows the rows shown were folded from, and the ends of turns that left no row, each with the end shown before it. */
const wholes = new WeakMap<Rows, Rows>();
const silences = new WeakMap<Rows, ReadonlyMap<string, TranscriptItem>>();
const NO_SILENCE: ReadonlyMap<string, TranscriptItem> = new Map();

function silentEnds(
  runs: Folded['runs'],
  held: ReadonlyMap<string, TranscriptItem> = NO_SILENCE
): ReadonlyMap<string, TranscriptItem> {
  const ends = new Map<string, TranscriptItem>();
  let shown: TranscriptItem | undefined;
  for (const { end, silent } of runs) {
    if (!silent) shown = end ?? shown;
    else if (end?.id != null && shown) ends.set(String(end.id), shown);
  }
  if (ends.size === 0) return NO_SILENCE;
  return ends.size === held.size && [...ends].every(([id, end]) => held.get(id) === end) ? held : ends;
}

/** All the rows, folded or not, that `rows` were made from. */
export const wholeRows = (rows: Rows): Rows => wholes.get(rows) ?? rows;

/** `list` holds the rows of `rows`, with others drawn among them. */
export function noteFoldedAs(list: Rows, rows: Rows): void {
  const whole = wholes.get(rows);
  if (whole) wholes.set(list, whole);
}

/** The ends of turns that left no row among `rows`, by id: the end that stands for each. */
export const silentEndsOf = (rows: Rows): ReadonlyMap<string, TranscriptItem> => silences.get(rows) ?? NO_SILENCE;

const wholePlaces = carriedFirsts((row: Row) => row.key);
const shownPlaces = carriedFirsts((row: Row) => (row._tag === 'TurnWork' ? undefined : sourceOf(row)));
/** The line each folded row stands behind, by the key of the row. */
const linePlaces = carriedState<Row, CarriedFacts<string, number>>({
  make: () => new CarriedFacts(),
  rewind: (state, from) => state.rewind(from),
  read(state, rows, from) {
    for (let at = from; at < rows.length; at += 1) {
      const row = rows[at] as Row;
      if (row._tag === 'TurnWork') for (const own of row.rows) state.set(at, sourceOf(own), at);
    }
  },
});

/** Where the row `rows[index]` was made of stands among `wholeRows(rows)`; -1 for the line of a stretch. */
export function wholeIndex(rows: Rows, index: number): number {
  const whole = wholeRows(rows);
  const row = rows[index] as Row;
  if (whole === rows) return index;
  return row._tag === 'TurnWork' ? -1 : (wholePlaces(whole).get(sourceOf(row)) ?? -1);
}

/** Where `whole[at]` is drawn among `rows`: the last row made of it, else the line it is folded behind, else the row it
 *  would stand under; -1 when there is none. */
export function shownIndex(rows: Rows, at: number): number {
  const whole = wholeRows(rows);
  if (whole === rows) return at;
  const places = shownPlaces(rows);
  const { key } = whole[at] as Row;
  let shown = places.get(key);
  if (shown !== undefined) {
    while (madeOf.get(rows[shown + 1] as Row) === key) shown += 1;
    return shown;
  }
  const line = linePlaces(rows).get(key) ?? -1;
  for (let above = at - 1; line < 0 && above >= 0; above -= 1) {
    shown = places.get((whole[above] as Row).key);
    if (shown !== undefined) return shown;
  }
  return line;
}

const NO_HANDOFFS: readonly Handoff[] = [];
const handoffSeats = new WeakMap<Rows, ReadonlyMap<number, readonly Handoff[]>>();

/** The hand-off lines drawn under each row, those of a folded row under the line it is behind. */
export function handoffsShown(rows: Rows): ReadonlyMap<number, readonly Handoff[]> {
  const whole = wholeRows(rows);
  if (whole === rows) return handoffPlaces(rows).lines;
  let seats = handoffSeats.get(rows);
  if (!seats) {
    const made = new Map<number, readonly Handoff[]>();
    for (const at of [...handoffPlaces(whole).lines.keys()].sort((a, b) => a - b)) {
      const seat = shownIndex(rows, at);
      made.set(seat, [...(made.get(seat) ?? NO_HANDOFFS), ...handoffLinesAt(whole, at)]);
    }
    seats = made;
    handoffSeats.set(rows, seats);
  }
  return seats;
}

export const handoffsShownAt = (rows: Rows, index: number): readonly Handoff[] =>
  handoffsShown(rows).get(index) ?? NO_HANDOFFS;

const behind = (row: TurnWorkRow): Rows => row.rows.flatMap((own) => openedRows(own, row.thoughts === true));

/** The keys of the rows a line opens to. */
export const keysBehind = (row: TurnWorkRow): string[] => behind(row).map(({ key }) => key);

/** The closed line the row `key` stands behind; none where the row shows, more of it than what its calls made. */
export function lineOver(rows: Rows, key: string): TurnWorkRow | undefined {
  const at = rows.findIndex((row) => row._tag === 'TurnWork' && !row.open && keysBehind(row).includes(key));
  if (at < 0) return undefined;
  const shows = rows.slice(at + 1).some((row) => row.key === key && !(row._tag === 'ToolActivity' && row.made));
  return shows ? undefined : (rows[at] as TurnWorkRow);
}

const searches = new WeakMap<Rows, { rows: Rows; first: readonly number[] }>();

/** The rows a find reads: `rows`, with what stands behind each closed line in its place. `first`: where each row of `rows`
 *  begins among them. */
export function searchedRows(rows: Rows): { rows: Rows; first: readonly number[] } {
  let search = searches.get(rows);
  if (!search) {
    const all: Row[] = [];
    const over = new Set<string>();
    const first = rows.map((row, at) => {
      const begins = all.length;
      if (row._tag !== 'TurnWork') {
        if (!over.has(row.key)) all.push(row);
      } else if (!row.open) {
        const texts = new Set<string>();
        for (let next = at + 1; rows[next] && rows[next]?._tag !== 'TurnWork'; next += 1) {
          const shown = rows[next] as Row;
          if (shown._tag === 'AssistantPart') texts.add(shown.key);
        }
        for (const own of behind(row)) {
          if (texts.has(own.key)) continue;
          over.add(own.key);
          all.push(own);
        }
      }
      return begins;
    });
    search = { rows: all, first };
    searches.set(rows, search);
  }
  return search;
}
