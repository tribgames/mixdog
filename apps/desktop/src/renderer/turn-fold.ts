import { type Handoff, handoffLinesAt, handoffPlaces, taskReportIsQuiet } from './agent-chat-place';
import { holdsAskUser, toolCallsOf } from './ask-user-record';
import type { TranscriptItem } from './desktop-types';
import { CarriedFacts, carriedFirsts, carriedState, keptFrom, noteCarried, sharedPrefix } from './list-carry';
import { type ToolActivityView, toolActivityGroupExpands } from './tool-activity-expansion';
import { completionTone, isThreadDivider } from './transcript-primitives';
import {
  groupSteps,
  isTaskReportCard,
  isThought,
  isUnsaid,
  pushBandRest,
  type ToolActivityRow,
  type TranscriptRowModel,
  type TurnWorkRow,
  type WokenBy,
} from './transcript-rows';
import { desktopToolActivityCategory, flattenedToolActivityItems } from './transcript-tool-core';
import { visualizeCardCalls } from './visualize-card-model';
import { callsIn, leavesCards } from './working-line';

type Row = TranscriptRowModel;
type Rows = readonly Row[];
type BandRow = Extract<Row, { _tag: 'Thinking' }>;

// The rows of a turn with its work behind one line. A run (a prompt, or what the runtime woke the model with, to the next)
// is cut into stretches by what always stands outside: the person's messages, questions, errors, the dividers of the
// conversation; and where a reply had ended when a report set the model to work again, as if that had begun a turn of its
// own. The line of a stretch takes the place of its rows and tells what was used there; what they made for the person and
// the newest words stand under it. How the turn goes, and how long it took, is told under all of it: by the band, and by the
// end that takes its place. Where every text of the turn shows (`each`), each has a stretch of its own, and the line of what
// was done with it over it: calls that come after a text leave it where it stands over the end.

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

/** The line a compaction, or a change of the session, leaves across the conversation. */
const isDivider = (row: Row): boolean => row._tag === 'AssistantPart' && isThreadDivider(row.item);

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
const openRows = new WeakMap<Row, Rows>();
const aloneRows = new WeakMap<Row, Rows>();
const cardlessRows = new WeakMap<Row, Rows>();
const madeRows = new WeakMap<ToolActivityRow, ToolActivityRow>();
const madeUnderRows = new WeakMap<ToolActivityRow, ToolActivityRow>();
const endedRows = new WeakMap<ToolActivityRow, readonly ToolActivityRow[]>();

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
  const { steps: _steps, open, ...own } = row;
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

/** A tool row with the thoughts it ends in, after its last call, in a row of their own. */
function thoughtsApart(row: ToolActivityRow): readonly ToolActivityRow[] {
  let parts = endedRows.get(row);
  if (!parts) {
    const steps = groupSteps(row);
    const ends = new Set(steps.slice(steps.findLastIndex((step) => !isThought(step)) + 1));
    parts = cut(row, (step) => (ends.has(step) ? 'thoughts' : 'work'));
    endedRows.set(row, parts);
  }
  return parts;
}

/** A row of the stretch as it stands once its line is open: each thought by itself between the calls. `alone`: the stretch
 *  holds one thought and no more. `cardless`: what its calls made stands in a row under them (`madeRow`). */
function openedRows(row: Row, alone = false, cardless = false): Rows {
  const held = cardless ? cardlessRows : alone ? aloneRows : openRows;
  let rows = held.get(row);
  if (rows) return rows;
  rows = [row];
  if (row._tag === 'ToolActivity') {
    rows = cut(row, (step) => (isThought(step) ? undefined : 'calls'))
      .filter((part) => !groupSteps(part).every(isUnsaid))
      .map((part) => {
        const inside: ToolActivityRow = {
          ...part,
          inside: true,
          bare: true,
          ...(alone ? { alone } : {}),
          ...(cardless ? { cardless } : {}),
        };
        madeOf.set(inside, sourceOf(part));
        return inside;
      });
  } else if (row._tag === 'AssistantPart') rows = [{ ...row, inside: true }];
  held.set(row, rows);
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
/** What the calls of `row` made for the person. `under`: it stands under the text the calls came after, whether the line
 *  over that is open, and so beside the calls themselves. */
function madeRow(row: ToolActivityRow, under: boolean): ToolActivityRow {
  const held = under ? madeUnderRows : madeRows;
  let made = held.get(row);
  if (!made) {
    made = { ...row, ...(under ? { key: `${row.key}:cards` } : {}), made: true };
    madeOf.set(made, sourceOf(row));
    held.set(row, made);
  }
  return made;
}

const itemsOf = (row: Row): readonly TranscriptItem[] => {
  if (row._tag === 'ToolActivity') return groupSteps(row);
  return 'item' in row && row.item ? [row.item] : [];
};
/** The same, each call of a card that holds several by itself. */
const stepsOf = (row: Row): readonly TranscriptItem[] => itemsOf(row).flatMap(toolCallsOf);

/** `kept`: a row that stands outside the line without ending its stretch. `woken`: words of a stretch a report began. */
type Entry = { row: Row; does: 'work' | 'text' | 'kept' | 'aside'; woken?: true };
type Part = { entries: Entry[]; woken?: true; row?: undefined } | { entries?: undefined; row: Row; divides: boolean };

export interface TurnFoldInput {
  /** false: the rows stay as they are. */
  folds: boolean;
  /** Every text of a turn stands, each under a line of its own work; which of those lines start open. */
  each?: ToolActivityView['mode'];
  /** What the reader opened or shut, by the keys of the rows behind the line. */
  chosen: ReadonlyMap<string, boolean>;
  /** The reader is at something above the end: what he sees of the last turn stays until he is back. */
  waits: boolean;
  /** The conversation is being compacted: its divider takes the place of the band, which stands under the work. */
  compacting?: boolean;
  /** The rows reach the conversation's live end (`BandRest`). */
  rest?: boolean;
}

const isReportEntry = ({ row, does }: Entry): boolean => does === 'work' && stepsOf(row).every(isReport);

/** What the rows of a run say of it. */
function readRun(run: Rows) {
  const parts: Part[] = [];
  let entries: Entry[] | null = null;
  // Where the reports begin that came right after words, which had ended the reply: no call of theirs stands between.
  let heard = -1;
  let woken = false;
  let end: TranscriptItem | undefined;
  let stopped = false;
  let prompted = false;
  /** The model took up the reports that came after its words: they begin a stretch of their own. */
  const wake = () => {
    if (!entries || heard < 0) return;
    entries = entries.splice(heard);
    parts.push({ entries, woken: true });
    heard = -1;
    woken = true;
  };
  const outside = (row: Row, divides = false) => {
    entries = null;
    heard = -1;
    woken = false;
    parts.push({ row, divides });
  };
  const behind = (row: Row, does: Entry['does']) => {
    if (entries && does !== 'aside' && (heard >= 0 || entries.at(-1)?.does === 'text')) {
      const [first, ...others] = stepsOf(row);
      if (heard < 0 && first && isReport(first)) heard = entries.length;
      if (first && !(isReport(first) && others.every(isReport))) wake();
    }
    if (!entries) {
      entries = [];
      parts.push({ entries });
    }
    entries.push({ row, does, ...(woken && does === 'text' ? { woken } : {}) });
  };
  for (const row of run) {
    if (row._tag === 'UserMessage') {
      if (!inRun(row)) prompted = true;
      outside(row, Boolean(row.item.steered));
    } else if (row._tag === 'Error') {
      end ??= row.item;
      stopped = true;
      wake();
      outside(row);
    } else if (row._tag === 'ToolActivity') {
      if (end || (row.apart && !entries)) outside(row);
      else if (row.apart) behind(row, 'kept');
      else
        for (const part of questionsApart(row)) {
          if (part.items.some(holdsAskUser)) {
            wake();
            outside(part, true);
          } else behind(part, 'work');
        }
    } else if (row._tag !== 'AssistantPart') outside(row);
    else if (row.item.kind === 'assistant') {
      if (end) outside(row);
      else behind(row, 'text');
      end ??= row.completion;
    } else if (row.item.kind === 'turndone') {
      end = row.item;
      stopped = completionTone(row.item) !== 'complete';
      outside(row);
    } else if (isDivider(row)) {
      wake();
      outside(row, !end);
    } else if (!end && isReportNotice(row.item)) behind(row, 'work');
    else if (entries && !end)
      behind(row, row.item.kind === 'notice' && !taskReportIsQuiet(row.item.routine) ? 'kept' : 'aside');
    else outside(row);
  }
  return { parts, end, stopped, prompted };
}

/** The parts of a run with each text in one of its own: the thoughts that led to it, the text, and the calls that came after
 *  it; the first with all that was done before it. A report right after a text answers nothing in it and begins another; any
 *  other row stands where it came. */
function textsApart(parts: readonly Part[]): Part[] {
  return parts.flatMap((part): Part[] => {
    if (!part.entries) return [part];
    const own: Part[] = [];
    const begin = (first: Entry[]): Entry[] => {
      own.push({ entries: first });
      return first;
    };
    let entries: Entry[] | null = null;
    for (const entry of part.entries) {
      const before: Entry | undefined = entries?.at(-1);
      if (entry.does === 'text') {
        const led = before?.row._tag === 'ToolActivity' ? thoughtsApart(before.row) : [];
        const thoughts = led.at(-1);
        if (entries && !entries.some(({ does }) => does === 'text')) entries.push(entry);
        else if (!entries || !thoughts || !groupSteps(thoughts).every(isThought)) entries = begin([entry]);
        else {
          entries.splice(-1, 1, ...led.slice(0, -1).map((row): Entry => ({ row, does: 'work' })));
          entries = begin([{ row: thoughts, does: 'work' }, entry]);
        }
      } else if (entry.does !== 'work') {
        entries = null;
        own.push({ row: entry.row, divides: false });
      } else if (!entries || (before?.does === 'text' && stepsOf(entry.row).slice(0, 1).some(isReport)))
        entries = begin([entry]);
      else entries.push(entry);
    }
    return own;
  });
}

/** Whether the calls of `row` opened something its turn shows as a card at its end. */
const opensCard = (row: Row): boolean => row._tag === 'ToolActivity' && visualizeCardCalls(row.items).length > 0;

const cardRows = new WeakMap<Row, Row>();
/** The row of a reply with no word for the person, its text left out, where the cards of its turn stand under it, or the
 *  end of a turn the person began (`ends`). */
function cardRow(row: Row, run: Rows, ends: boolean): Row | undefined {
  if (row._tag !== 'AssistantPart' || !(row.turnChanges || (row.completion && (ends || run.some(opensCard)))))
    return undefined;
  let own = cardRows.get(row);
  if (!own) {
    own = { ...row, item: { ...row.item, text: '' } };
    cardRows.set(row, own);
  }
  return own;
}

/** The replies `rows[index]` stands with: those of its turn since its last work, else all of them. */
export function repliesWith(rows: Rows, index: number): readonly TranscriptItem[] {
  const over = rows.findLastIndex((row, at) => at < index && row._tag === 'TurnWork');
  const line = rows[over];
  const behind = line?._tag === 'TurnWork' ? line.rows : [];
  const worked = behind.findLastIndex((row) => itemsOf(row).some((item) => item.kind !== 'assistant'));
  const before = new Set(behind.slice(0, worked + 1).map(({ key }) => key));
  const replies: TranscriptItem[] = [];
  for (const [at, row] of rows.slice(over + 1, index + 1).entries()) {
    if (row._tag !== 'AssistantPart' || row.turnKey !== rows[index]?.turnKey || row.item.kind !== 'assistant') continue;
    if (over + 1 + at === index || !(row.inside || before.has(row.key))) replies.push(row.item);
  }
  return replies;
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
    a.runs === b.runs &&
    a.line === b.line &&
    a.work === b.work &&
    a.over === b.over &&
    a.writing === b.writing &&
    a.tools === b.tools &&
    a.thoughts === b.thoughts &&
    sameKeys(a.shown, b.shown) &&
    sameWoke(a.woke, b.woke) &&
    a.rows.length === b.rows.length &&
    a.rows.every((row, at) => row === b.rows[at])
  );
}

const footBands = new WeakMap<TurnWorkRow, { band: BandRow; row: BandRow }>();
function bandUnder(band: BandRow, fold: TurnWorkRow): BandRow {
  const held = footBands.get(fold);
  if (held?.band === band) return held.row;
  const row = { ...band, fold };
  footBands.set(fold, { band, row });
  return row;
}

function foldRun(
  run: Rows,
  {
    each,
    chosen,
    compacting,
    stays,
    held,
  }: Pick<TurnFoldInput, 'each' | 'chosen' | 'compacting'> & {
    /** The keys of the rows the reader has before him, where they stay. */
    stays: ReadonlySet<string>;
    /** The rows shown before, by key. */
    held: ReadonlyMap<string, Row>;
  }
): { rows: Row[]; end?: TranscriptItem; silent?: boolean } {
  const { end, stopped, prompted, ...read } = readRun(run);
  const parts = each ? textsApart(read.parts) : read.parts;
  const band = run.at(-1);
  // The turn's end is still to come: it works, or its band stands for what is on its way.
  const goesOn = !end && band?._tag === 'Thinking';
  const live = goesOn && band.active;
  const stretches = parts.filter((part) => part.entries?.some(({ does }) => does === 'work'));
  const calling = parts.filter((part) => part.entries?.some(({ row }) => isCalls(row)));
  const last = parts.findLastIndex((part) => part.entries);
  const after = parts.slice(last + 1).flatMap((part) => (part.row && part.divides ? [part.row] : []));
  const lastOpen = last >= 0 && after.every(isDivider);
  // What the turn does from here on stands under the divider.
  const divided = compacting === true || after.some(isDivider);
  const woke = prompted ? undefined : wokenBy(parts.find((part) => part.entries)?.entries);
  const isWord = ({ row, does, woken }: Entry) =>
    does === 'text' && (each !== undefined || !(wordless(row) && (woken || !prompted)));
  const lastWords = parts.flatMap((part) => part.entries ?? []).findLast(({ does }) => does === 'text');
  // A report may land over what a line was named after: the line that stands goes on.
  const lineKey = (entries: readonly Entry[]): string => {
    const keys = entries.map(({ row }) => `${row.key}:work`);
    return keys.find((key) => held.get(key)?._tag === 'TurnWork') ?? (keys[0] as string);
  };
  const seen = stretches.some((part) => part.entries && stays.has(lineKey(part.entries)));
  if (woke && !each && !live && !stopped && !seen && !(lastWords && isWord(lastWords)) && !keepsForPerson(parts)) {
    // Nothing for the person came of what woke the turn. A message of his that waits stands on.
    const waiting = run.findIndex((row, at) => row._tag === 'TurnGap' && inRun(run[at + 1]));
    const rest = waiting >= 0 ? run.slice(waiting) : run.filter((row) => row._tag === 'Thinking');
    return { rows: [...rest], silent: true, ...(end ? { end } : {}) };
  }

  const out: Row[] = [];
  let lineStands: TurnWorkRow | undefined;
  for (const [index, part] of parts.entries()) {
    if (part.row) {
      out.push(part.row);
      continue;
    }
    const isLast = index === last && lastOpen;
    const working = live && isLast && !divided;
    // A report that comes under the words waits unseen: the turn may end before it takes that up.
    const come = part.entries;
    const told = goesOn && isLast ? come.findLastIndex(({ does }) => does === 'text') + 1 : 0;
    const entries = told > 0 && come.slice(told).every(isReportEntry) ? come.slice(0, told) : come;
    if (!entries.some(({ does }) => does === 'work')) {
      for (const entry of entries) {
        const { row, does } = entry;
        const shows = does === 'text' && !isWord(entry) ? cardRow(row, run, prompted) : row;
        if (shows) out.push(shows);
      }
      continue;
    }
    const key = lineKey(entries);
    const steps = entries.flatMap(({ row, does }) => (does === 'work' ? itemsOf(row) : []));
    const calls = () => flattenedToolActivityItems(steps.filter((step) => !isThought(step)));
    const open =
      entries.map(({ row }) => chosen.get(row.key)).find((said) => said !== undefined) ??
      (each !== undefined && toolActivityGroupExpands(calls(), each));
    const thoughts = steps.every(isThought);
    const alone = thoughts && steps.filter((step) => !isUnsaid(step)).length === 1;
    // The newest words of every stretch stand: what came last before a message of the person is what he answered.
    const newest = entries.findLast(isWord)?.row;
    const stands = (entry: Entry) =>
      entry.does === 'kept' || (isWord(entry) && (each || entry.row === newest || stays.has(entry.row.key)));
    const shown = open ? [] : entries.filter(stands);
    const tail = entries.findLast(({ does }) => does !== 'kept');
    const trailing = isLast && tail?.does === 'text' ? tail.row : undefined;
    const work = entries.findLast(({ row }) => row._tag === 'ToolActivity')?.row as ToolActivityRow | undefined;
    const wokeHere = part.woken || each ? wokenBy(entries) : part === stretches[0] ? woke : undefined;
    const own: TurnWorkRow = {
      _tag: 'TurnWork',
      key,
      turnKey: entries[0]?.row.turnKey ?? '',
      rows: entries.map(({ row }) => row),
      open,
      ...(shown.length > 0 ? { shown: shown.map(({ row }) => row.key) } : {}),
      ...(thoughts ? { thoughts } : {}),
      ...(wokeHere ? { woke: wokeHere } : {}),
      ...(goesOn ? { runs: true } : {}),
    };
    if (working) {
      own.line = true;
      if (work) own.work = work;
      if (trailing) own.over = true;
      if (trailing?._tag === 'AssistantPart' && trailing.live) own.writing = true;
    } else {
      own.tools = callsIn(own.rows).length;
      const [counted, ...others] = calling.length > 0 ? calling : stretches;
      const alone = part === counted && others.length === 0 && !parts.some((other) => other.row && other.divides);
      if (alone && end) own.tools = Math.max(own.tools, Number(end.toolCount) || 0);
    }
    const was = held.get(key);
    const line = was?._tag === 'TurnWork' && sameWork(was, own) ? was : own;
    // Thoughts of which the person has no word have no line: it would open nothing.
    if (!steps.every(isUnsaid)) {
      out.push(line);
      if (working) lineStands = line;
    }
    // The calls that came after the text and left something for the person.
    const text = each ? entries.findIndex(isWord) : -1;
    const cardsUnder = (text < 0 ? [] : entries.slice(text + 1)).flatMap(({ row }) =>
      row._tag === 'ToolActivity' && leavesCards(row.items) ? [row] : []
    );
    const isUnder = (row: Row) => cardsUnder.some((own) => own === row);
    // What the line over a text opens to stands between the two.
    const inOrder = each && open ? [...entries].sort((a, b) => Number(isWord(a)) - Number(isWord(b))) : entries;
    for (const entry of inOrder) {
      const { row, does } = entry;
      if (does === 'text' && !isWord(entry)) {
        const cards = cardRow(row, run, prompted);
        if (cards) out.push(cards);
        continue;
      }
      if (open && !(each ? isWord(entry) : row === trailing)) out.push(...openedRows(row, alone, isUnder(row)));
      else if (does === 'kept') out.push(row);
      else if (does === 'text' && (open || stands(entry))) out.push(row);
      else if (row._tag === 'ToolActivity' && leavesCards(row.items)) out.push(madeRow(row, isUnder(row)));
    }
    if (open) out.push(...cardsUnder.map((row) => madeRow(row, true)));
  }
  if (live && lineStands) out[out.length - 1] = bandUnder(band, lineStands);
  // An end whose reply says nothing to the person has no row to stand in.
  const silent = !prompted && lastWords !== undefined && !isWord(lastWords);
  const rows = each ? out : out.map((_, index) => copiedRow(out, index));
  return { rows, ...(end ? { end } : {}), ...(silent ? { silent } : {}) };
}

interface Folded {
  rows: Rows;
  each: TurnFoldInput['each'];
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
  return (rows: Rows, { folds, each, chosen, waits, compacting, rest = false }: TurnFoldInput): Rows => {
    if (!folds) {
      prior = null;
      return rows;
    }
    const was = prior?.chosen === chosen && prior.each === each ? prior : null;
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
      const { rows: shown, ...said } = foldRun(rows.slice(from, to), { each, chosen, compacting, stays, held });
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
    prior = { rows, each, chosen, out: shown, runs, ...(stayKey === undefined ? {} : { stayFrom: stayKey }) };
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

/** Whether `rows[at]` is the gap over another turn: a message that waits for the turn over it begins none. */
export function beginsTurn(rows: Rows, at: number): boolean {
  const next = rows[at + 1];
  return rows[at]?._tag === 'TurnGap' && !(next?._tag === 'UserMessage' && next.item.steer);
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
/** The rows of what calls made for the person (`madeRow`). */
const madePlaces = carriedFirsts((row: Row) => (row._tag === 'ToolActivity' && row.made ? sourceOf(row) : undefined));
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

/** Where `whole[at]` is drawn among `rows`: the last row made of it, whatever stands between them, else the line it is folded behind, else the row it
 *  would stand under; -1 when there is none. */
export function shownIndex(rows: Rows, at: number): number {
  const whole = wholeRows(rows);
  if (whole === rows) return at;
  const places = shownPlaces(rows);
  const { key } = whole[at] as Row;
  let shown = madePlaces(rows).get(key) ?? places.get(key);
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

const behind = (row: TurnWorkRow): Rows => row.rows.flatMap((own) => openedRows(own));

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
        // What its calls made is read with the calls.
        if (!over.has(row.key) && !(row._tag === 'ToolActivity' && row.made)) all.push(row);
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
