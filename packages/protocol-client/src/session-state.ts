// Folds `thread/snapshot` and thread feed notifications into `DesktopSessionState` (apps/desktop/src/shared/contract-session.ts, protocol.md §2.5, §5.1, §8.5).
import type {
  Json,
  JsonRpcNotification,
  ProtocolClient,
  RequestBook,
  RequestId,
  ServerRequest,
  StreamPosition,
  ThreadReducer,
} from './api.ts';
import { streamPositionReached } from './api.ts';
import { asObj, isObj } from './obj.ts';
import type { Obj } from './obj.ts';
import {
  heldInPlace,
  keepWholeThought,
  historyPositionOf,
  isTranscriptUndrawnToolRow,
  itemRows,
  mergeToolRows,
  mergeToolRowsFrom,
  mergeToolRowsSteps,
  rowOf,
  rowsOf,
  setHistoryPositions,
  textPaints,
  thoughtText,
} from './rows.ts';
import {
  adoptHeldText,
  cutAfter,
  foldWork,
  runUnchanged,
  shownAt,
  emptied,
  runRows,
  tailRun,
  transcriptChanged,
  unitShowing,
  viewRuns,
  windowChanged,
  type HeldUnit,
  type HeldWindow,
  type RowOwner,
  type WindowRun,
} from './positioned.ts';

/** The projection the UI reads: a flat record of `DesktopSessionState` fields. */
export type DesktopSessionState = Readonly<Record<string, Json>>;

/** Assistant text being streamed: the item id, the row identity the tail will take over, and the text so far, held as its
 *  completed lines (`lines`, up to and including the last newline) and the unfinished line after them (`rest`). A delta is
 *  appended to these two parts by looking only at the delta, so the reply so far is never rescanned or flattened per token.
 *  Its identity carries `textEpoch`, new for each live text begun (a first delta, `item/started`, a snapshot's in-progress
 *  item) and kept by every delta after: while it stays, the text only grew, so a reader goes on from what it showed
 *  without comparing the text with the one before. */
interface Live {
  readonly id: string;
  readonly identity: Obj;
  readonly lines: string;
  readonly rest: string;
  /** The newest row held when the text began, shown or not (null: none): its row is placed after it when it ends. */
  readonly after: Json;
}

let liveTextEpochs = 0;

/** A `textEpoch` no live text had before. */
const newTextEpoch = (): number => {
  liveTextEpochs += 1;
  return liveTextEpochs;
};

/** `text` cut at its last newline. */
function splitLive(text: string): { lines: string; rest: string } {
  const cut = text.lastIndexOf('\n') + 1;
  return { lines: text.slice(0, cut), rest: text.slice(cut) };
}

/** `live` with `delta` appended. */
function appendLive(live: Live, delta: string): Live {
  const cut = delta.lastIndexOf('\n') + 1;
  if (cut === 0) return { ...live, rest: live.rest + delta };
  return { ...live, lines: live.lines + live.rest + delta.slice(0, cut), rest: delta.slice(cut) };
}

/** Whether the live row shows an unfinished line (`liveFields` sets `streamingPartial`). */
const showsPartial = (live: Live): boolean => (live.lines ? live.rest !== '' : /\S/.test(live.rest));

/** The thinking the model is at: the reasoning item in progress and its text so far. Its row enters the rows when it ends;
 *  the core tells it ended before the text that follows it, or that text goes on under it while its words are still to come:
 *  while it is live it stands after every row held. */
interface Thought {
  readonly id: string;
  readonly turnId?: string;
  readonly text: string;
  /** Something of it paints: a provider that tells no thinking opens an item and says nothing in it. */
  readonly said: boolean;
  /** The text that was live as it began: it stands after that one, and before any begun since. */
  readonly behind?: string | undefined;
}
const thoughtOf = (id: string, text: string, turnId: unknown, behind: string | undefined): Thought => ({
  id,
  text,
  said: /\S/.test(text),
  behind,
  ...(typeof turnId === 'string' && turnId ? { turnId } : {}),
});
const isLiveThought = (item: Obj): boolean => item.type === 'reasoning' && asObj(item.meta).status === 'inProgress';

/** The reducer state of one thread feed. */
export interface SessionFold {
  readonly sessionId: string;
  /** Transcript rows (`DesktopTranscriptItem`), in feed order. */
  readonly items: readonly Obj[];
  /** Fields owned by section notifications and `thread/snapshot.state`; an absent field is absent here. */
  readonly fields: Readonly<Obj>;
  readonly live: Live | null;
  /** The thinking in progress (null: none). */
  readonly thought?: Thought | null;
  /** How many times the rows changed structure (`structureRevision`: an item entered, was replaced, or the log was cut back). */
  readonly structureRevision: number;
  /** A live row has shown an unfinished line (`streamingPartial`) since the fold began: from then on the field is held, `null`
   *  between lines, as Node's store holds it (turn-stream.mjs:197 sets it, :214 clears it to null; the first draft has none). */
  readonly partialShown?: boolean;
  /** The core's `thread/frame` announcements since the fold began: Node's publications of the state (frame-batched-store.mjs). */
  readonly frames?: number;
  /** `structureRevision` as Node's frames commit it: one up per frame that changed the rows' structure (frame-batched-store.mjs:37). */
  readonly framedRevision?: number;
  /** The `thread/snapshot` this fold grew from, a new object per snapshot: a reader that holds an earlier fold tells a fold
   *  that replaced it from one that advanced it. The invariant its readers rely on (`subscribeFramedSessionStates`, the desktop's
   *  session lane): every snapshot's fold gets a fresh object (`initialSteps`), and every incremental step keeps it as it is
   *  (the reducer spreads the fold). test/framed-states.test.ts fails when either stops holding. */
  readonly origin?: object;
  /** The ids of the core items this fold holds, oldest first: the snapshot's, then each item the feed brought, whether or not it
   *  has a row (thinking with no word has none, a run of tool calls is one card). A `thread/resume` window counts these, and the first
   *  is where the window begins (`transcriptWindowStart`); both are read here, never counted beside the fold. */
  readonly coreItems?: readonly string[];
  /** What the core holds above the window, as its last snapshot or history reset said: 'held', the thread's start is inside
   *  the window; 'older', older items exist. Stated either way (`transcriptHistory`): a state without it comes from a host that
   *  says nothing, which is neither. */
  readonly history?: 'held' | 'older';
  /** The history resets (`thread/historyReset`: a rewind, a clear) folded since the snapshot: the window after one is another
   *  window, even when it still begins at the same item (`transcriptGeneration`). */
  readonly generation?: number;
  /** The clears among them (`reason: 'clear'`): the conversation began again (`transcriptClears`). */
  readonly clears?: number;
  /** A positioned subscription's window (`thread/snapshot.window`): the stored records it holds. `items` are then the rows of
   *  the run that holds the followed tail, then `loose`. */
  readonly held?: HeldWindow;
  /** Of a positioned fold: the rows no stored record shows yet (the running turn's rows in progress, a text that streamed
   *  before the one streaming now, a row shown ahead of its record), oldest first. They stand at the transcript's newest
   *  end, and give way to their record by identity. */
  readonly loose?: readonly Obj[];
  /** Of a positioned fold: the rows made for the stretches shown apart from the tail, carried from fold to fold of the
   *  thread (one holder, by reference). An entry lives as long as its stretch is shown (`positionedFields`). */
  readonly views?: Map<HeldUnit, ViewRows>;
  /** `toolApprovalResult` as `serverRequest/resolved` told it for a request this thread asked, laid in by the request book
   *  until the thread's own result catches up (`caughtUp`), so it shows in the update that clears `toolApproval`. */
  readonly resolvedApproval?: Obj;
  /** How the last card this thread showed for another thread's request ended (a sub-agent's, a room member's): that thread's
   *  `toolApprovalResult` as `serverRequest/resolved` told it, laid in by the request book. */
  readonly shownApprovalResult?: Obj;
  /** The questions this thread asked that ended and whose record has not landed, laid in by the request book: the projection
   *  shows each call answered as its record will be (`withHeldQuestions`). */
  readonly heldQuestions?: readonly HeldQuestion[];
}

/** The core item each row was folded from (a row's id is not always its item's: a prompt's row is named by its submission). */
const rowItems = new WeakMap<Obj, string>();
/** The rows only the running turn shows, until a record, their own end or the turn's takes them: a call shown before its
 *  message is stored (`item/started` or snapshot items stamped `meta.ext.provisional`), and a text that streamed before the
 *  one streaming now (`withLiveHeld`). */
const provisionalRows = new WeakSet<Obj>();
const isHeldText = (row: Obj): boolean => row.kind === 'assistant' && provisionalRows.has(row);

const isProvisionalToolItem = (item: Obj, method: string): boolean =>
  item.type === 'toolCall' && (method === 'item/started' || asObj(asObj(item.meta).ext).provisional === true);
const isWithdrawnItem = (item: Obj): boolean => asObj(asObj(item.meta).ext).withdrawn === true;

/** Records `rows` as the rows a notification folded `item` to. */
function ownNotifiedRows(rows: readonly Obj[], item: Obj, method: string): void {
  const provisional = isProvisionalToolItem(item, method);
  for (const folded of rows) {
    rowItems.set(folded, String(item.id));
    if (provisional) provisionalRows.add(folded);
  }
}

/** `held` with `item`: unchanged when the fold holds it already, or when it is re-sent archived (an archived item the fold does
 *  not hold lies above its window, older than the compaction's divider). */
function holding(held: readonly string[], item: Obj): readonly string[] {
  const id = item.id;
  if (typeof id !== 'string' || held.lastIndexOf(id) >= 0) return held;
  if (asObj(asObj(item.meta).ext).archived === true) return held;
  return [...held, id];
}

/** Where in `held` the item lies that the core names `shown`: the core names an item by the id a client shows for it, which
 *  is the submission id for a prompt that carries one (mutation.rs `before_rewind`) and the item's own id otherwise, row or
 *  no row. -1 when the fold does not hold it. */
function boundaryItem(s: SessionFold, held: readonly string[], shown: string): number {
  const own = held.lastIndexOf(shown);
  if (own >= 0) return own;
  let at = s.items.length - 1;
  while (at >= 0 && s.items[at]!.id !== shown) at--;
  const item = at < 0 ? undefined : rowItems.get(s.items[at]!);
  return item === undefined ? -1 : held.lastIndexOf(item);
}

const ownRow: RowOwner = (row, item) => void rowItems.set(row, item);
/** `ownRow` for a record stored after its rows were shown: a row shown for it is held in place of the stored row when the
 *  two are the same row (`heldInPlace`); otherwise the stored row takes its texts (`adoptHeldText`). A thought told with its
 *  record alone takes the text it streamed (`keepWholeThought`). */
const ownShown = (shown: readonly Obj[] | undefined, thought: Thought | null): RowOwner => {
  if (!shown?.length && !thought) return ownRow;
  return (row, item) => {
    ownRow(row, item);
    if (thought?.id === item) keepWholeThought(row, thought);
    const prior = shown?.find((candidate) => candidate.id === row.id && rowItems.get(candidate) === item);
    if (!prior) return undefined;
    if (heldInPlace(row, prior)) {
      provisionalRows.delete(prior);
      return prior;
    }
    adoptHeldText(row, prior);
    return undefined;
  };
};
const itemOfRow = (row: Obj): string | undefined => rowItems.get(row);

/** How the rows shown are laid out: the tail run's records, and where the rows of each begin. It belongs to one row
 *  array and moves on to the array made from it (`positionedItems`), so a frame places only what it changed. */
interface Layout {
  positions: readonly string[];
  readonly index: Map<string, number>;
  /** `starts[i]`: where the rows of `positions[i]` begin; `starts[positions.length]`: where the rows that stand last do. */
  readonly starts: number[];
}
const layouts = new WeakMap<readonly Obj[], Layout>();

/** The rows of one record of the run onto `out`. */
function pushBlock(out: Obj[], unit: HeldUnit | undefined): void {
  const rows = unit?.rows ?? [];
  const work = foldWork();
  if (work) work.placed += rows.length;
  for (const row of rows) out.push(row);
}

const NO_POSITIONS: readonly string[] = [];

/** The rows a positioned fold shows on its live tail, a function of what it holds: the records of the followed tail's
 *  run in their order, then the rows no record shows yet (`loose`).
 *
 *  `prior` and `dirty`: the rows shown before this change and the records whose rows it changed. Only those records'
 *  rows are placed again; the rest are the rows `prior` holds. Without them every row is placed. `from`: no row before
 *  it changed. */
function positionedItems(
  held: HeldWindow,
  loose: readonly Obj[],
  prior?: readonly Obj[],
  dirty?: readonly string[]
): { items: readonly Obj[]; from: number; same?: { until: number; moved: number } } {
  const positions = tailRun(held)?.positions ?? NO_POSITIONS;
  const last = loose;
  const work = foldWork();
  // The rows no record shows are read each time: they are the running turn's few.
  if (work) work.placed += last.length;
  const block = (out: Obj[], position: string): void => pushBlock(out, held.units.get(position));
  const layout = prior && dirty ? layouts.get(prior) : undefined;
  const old = layout?.positions ?? NO_POSITIONS;
  const count = old.length;
  // The first and last record of the run whose rows changed, as the layout numbers them.
  let first = count;
  let final = -1;
  if (layout)
    for (const position of dirty ?? []) {
      const at = layout.index.get(position);
      if (at === undefined) continue;
      first = Math.min(first, at);
      final = Math.max(final, at);
    }
  const sameEnds = (to: number): boolean => to === 0 || (positions[0] === old[0] && positions[to - 1] === old[to - 1]);
  if (
    layout &&
    prior &&
    positions.length === count &&
    sameEnds(count) &&
    (final < 0 || positions[final] === old[final])
  ) {
    // The run holds the records it held: the changed stretch is placed again between the rows before and after it.
    const { starts } = layout;
    const lastFrom = starts[count]!;
    let sameLast = prior.length - lastFrom === last.length;
    for (let at = 0; sameLast && at < last.length; at += 1) sameLast = prior[lastFrom + at] === last[at];
    if (final < 0) {
      if (sameLast) return { items: prior, from: prior.length };
      first = count;
    }
    const begin = starts[first]!;
    const rows: Obj[] = [];
    for (let at = first; at <= final; at += 1) {
      starts[at] = begin + rows.length;
      block(rows, positions[at]!);
    }
    const resume = final < 0 ? lastFrom : starts[final + 1]!;
    const moved = begin + rows.length - resume;
    if (moved !== 0) {
      if (work) work.copied += count - final;
      for (let at = final + 1; at <= count; at += 1) starts[at]! += moved;
    }
    const items = prior.slice(0, begin).concat(rows, prior.slice(resume, lastFrom), last as Obj[]);
    if (work) work.copied += items.length;
    layouts.delete(prior);
    layout.positions = positions;
    layouts.set(items, layout);
    // The rows after the changed stretch are the ones held, to the end, when the rows no record shows are too.
    return {
      items,
      from: unchangedFrom(items, prior, begin, rows.length + last.length),
      ...(sameLast && final >= 0 ? { same: { until: begin + rows.length, moved } } : {}),
    };
  }
  const grown = positions.length === count + 1 && !layout?.index.has(positions[count]!);
  const shrunk = positions.length === count - 1 && final >= 0;
  if (layout && prior && (grown || shrunk) && sameEnds(first)) {
    // A record joined the run's end, or one left it: the rows from the first one changed on are placed again.
    const { starts, index } = layout;
    const begin = starts[first]!;
    for (let at = first; at < count; at += 1) index.delete(old[at]!);
    starts.length = first;
    const rows: Obj[] = [];
    for (let at = first; at < positions.length; at += 1) {
      starts.push(begin + rows.length);
      index.set(positions[at]!, at);
      block(rows, positions[at]!);
    }
    starts.push(begin + rows.length);
    const items = prior.slice(0, begin).concat(rows, last as Obj[]);
    if (work) work.copied += items.length;
    layouts.delete(prior);
    layout.positions = positions;
    layouts.set(items, layout);
    return { items, from: unchangedFrom(items, prior, begin, rows.length + last.length) };
  }
  const items: Obj[] = [];
  const starts: number[] = [];
  const index = new Map<string, number>();
  positions.forEach((position, at) => {
    starts.push(items.length);
    index.set(position, at);
    block(items, position);
  });
  starts.push(items.length);
  for (const row of last) items.push(row);
  layouts.set(items, { positions, index, starts });
  return { items, from: 0 };
}

/** The first row from `begin` on that `items` does not share with `prior`, looking at no more than the `placed` rows
 *  placed anew. */
function unchangedFrom(items: readonly Obj[], prior: readonly Obj[], begin: number, placed: number): number {
  const until = Math.min(begin + placed, items.length, prior.length);
  let from = begin;
  while (from < until && items[from] === prior[from]) from += 1;
  return from;
}

/** `loose` without the rows a held record shows: a record's rows are its unit's. */
function unshown(held: HeldWindow, loose: readonly Obj[]): readonly Obj[] {
  if (loose.length === 0) return loose;
  const kept = loose.filter((row) => !shownIn(held, row.id) && !shownIn(held, rowItems.get(row)));
  return kept.length === loose.length ? loose : kept;
}
const shownIn = (held: HeldWindow, id: unknown): boolean => shownAt(held, id) !== undefined;

/** `s` holding `held` and `loose`; `told`: the change is a publication of its own (no `thread/frame` follows a window's
 *  change), so the frame count moves with it. `dirty`: the records whose rows the change touched (`positionedItems`);
 *  null: any of them. */
function withHeld(
  s: SessionFold,
  held: HeldWindow,
  loose: readonly Obj[],
  told: boolean,
  dirty: readonly string[] | null
): SessionFold {
  const placed = dirty === null ? positionedItems(held, loose) : positionedItems(held, loose, s.items, dirty);
  const { items } = placed;
  // As a fold of no window does (`oweTranscript`): the transcript is merged on from the one held, from the first row
  // that is not the row held there, and its reader is told which leading rows it keeps. A change that names the
  // records it touched knows that row; one that may touch any (a window's change) finds it.
  let { from } = placed;
  if (dirty === null) {
    const shared = Math.min(items.length, s.items.length);
    while (from < shared && items[from] === s.items[from]) from += 1;
  }
  if (items !== s.items) oweTranscript(s.items, items, from, placed.same);
  return {
    ...s,
    held,
    loose,
    items,
    live: s.live && anchored(s.live, s.loose ?? [], items, items.length - loose.length),
    views: s.views ?? new Map(),
    structureRevision: s.structureRevision + 1,
    ...(told ? { frames: (s.frames ?? 0) + 1, framedRevision: (s.framedRevision ?? 0) + 1 } : {}),
  };
}

/** The folding of a notification a positioned fold reads its own way; undefined for one it folds as any fold does.
 *  `thought`: the thinking in progress as the notification found it. */
function applyPositioned(
  s: SessionFold,
  held: HeldWindow,
  n: JsonRpcNotification,
  thought: Thought | null
): SessionFold | undefined {
  const p = asObj(n.params);
  switch (n.method) {
    case 'turn/started':
    case 'turn/completed': {
      const prior = s.loose ?? [];
      const kept = prior.filter((row) => !provisionalRows.has(row));
      if (kept.length !== prior.length) return { ...withHeld(s, held, kept, false, NO_POSITIONS), live: null };
      return withLive(s, null);
    }
    case 'item/started':
    case 'item/completed': {
      // A record's rows reach the window as its unit (`thread/transcript/changed`), which states where it stands. These
      // are the rows of the running turn no record shows yet: they stand at the newest end until their record is told.
      const item = asObj(p.item);
      const live = s.live?.id === item.id && n.method === 'item/completed' ? null : s.live;
      const rows = notifiedRows(n, item, thought);
      const [row] = rows;
      if (n.method === 'item/completed' && (row === undefined || isWithdrawnItem(item))) {
        const targetId = String(item.id);
        const prior = s.loose ?? [];
        const kept = prior.filter((shown) => shown.id !== item.id && rowItems.get(shown) !== targetId);
        const left = kept.length === prior.length ? s : withHeld(s, held, kept, false, NO_POSITIONS);
        return live === s.live ? left : withLive(left, live);
      }
      if (row === undefined || shownIn(held, item.id)) return live === s.live ? s : withLive(s, live);
      if (item.type === 'agentMessage' && n.method === 'item/started') {
        return withLive(s, liveOf(item, row, s.items));
      }
      ownNotifiedRows(rows, item, n.method);
      const prior = s.loose ?? [];
      const loose = upsertAll(prior, rows, placeOf(s, prior, item, n.method)).items;
      const fields = withRoomViewField(s.fields, p.roomView);
      return { ...withHeld(s, held, loose, false, NO_POSITIONS), live, fields };
    }
    case 'thread/transcript/changed': {
      if (p.change === undefined) {
        // The feed moved on with a frame that tells other subscriptions a record's rows; what it carries beside them is ours.
        return p.roomView === undefined ? s : { ...s, fields: withRoomViewField(s.fields, p.roomView) };
      }
      if (p.lineage !== held.lineage) return s;
      const changed = transcriptChanged(held, p.change, ownShown(s.loose, thought));
      if (!changed) return s;
      // The rows shown for the record until it was stored give way to its unit: they are the same rows, by identity.
      const gone = new Set<unknown>([...changed.items, ...changed.rows.map((row) => row.id)]);
      const prior = s.loose ?? [];
      const kept = prior.filter((row) => !gone.has(rowItems.get(row)) && !gone.has(row.id));
      const next = withHeld(s, changed.window, kept.length === prior.length ? prior : kept, true, [changed.position]);
      return withoutThought(s.live && gone.has(s.live.id) ? withLive(next, null) : next, (id) => gone.has(id));
    }
    case 'thread/window/changed': {
      const window = windowChanged(held, p, ownRow);
      const next = withHeld(s, window, unshown(window, s.loose ?? []), true, null);
      const shown = (id: unknown): boolean => shownIn(window, id);
      return withoutThought(s.live && shown(s.live.id) ? withLive(next, null) : next, shown);
    }
    case 'thread/historyReset': {
      // A clear leaves nothing. A rewind keeps what the history holds up to its boundary: the records after it in its run go
      // (and the tail's run, when the boundary lies in an older one); a boundary no record held names lies outside every
      // range cut through, and the core's rebase of the window says which ranges went. The rows of no record are newer than
      // the boundary either way.
      const boundary = p.fromItemId === undefined ? undefined : String(p.fromItemId);
      const at = boundary === undefined ? undefined : unitShowing(held, boundary, itemOfRow);
      const cut = boundary === undefined ? emptied(held) : at === undefined ? held : cutAfter(held, at);
      return {
        ...withHeld(s, cut, [], false, null),
        live: null,
        history:
          typeof p.hasOlder === 'boolean'
            ? p.hasOlder
              ? 'older'
              : 'held'
            : boundary === undefined
              ? 'held'
              : s.history,
        generation: (s.generation ?? 0) + 1,
        ...(p.reason === 'clear' ? { clears: (s.clears ?? 0) + 1 } : {}),
      };
    }
    default:
      return undefined;
  }
}

/** The rows of a run shown apart from the tail, merged as the transcript is; the same array while the run holds the same
 *  units, so a change elsewhere in the window does not make the reader's rows anew. A run that reaches the transcript's
 *  newest end shows the rows no record holds yet after its own, as the tail does (`loose`). */
interface ViewRows {
  units: ReadonlyMap<string, HeldUnit>;
  loose: readonly Obj[];
  /** The run's rows as its records hold them, and merged as the reader is shown them. */
  raw: readonly Obj[];
  rows: Obj[];
}
const viewRowsCache = new WeakMap<WindowRun, ViewRows>();
const NO_ROWS: readonly Obj[] = [];
/** `byFirst`: the rows made for the stretches the fold showed last, by the first record of each. */
function viewRowsOf(
  held: HeldWindow,
  run: WindowRun,
  loose: readonly Obj[],
  byFirst: Map<HeldUnit, ViewRows> | undefined
): Obj[] {
  const last = run.newer === null ? loose : NO_ROWS;
  // The run as the window before held it, with the units it held: the rows made for it.
  const same = viewRowsCache.get(run);
  const first = held.units.get(run.positions[0] ?? '');
  if (same && same.loose === last && (same.units === held.units || runUnchanged(run, held.units, same.units))) {
    same.units = held.units;
    if (first) byFirst?.set(first, same);
    return same.rows;
  }
  const raw = last.length ? [...runRows(held, run), ...last] : runRows(held, run);
  const work = foldWork();
  if (work) work.copied += raw.length;
  // The rows it held of this stretch, as this run or as the run of an earlier window that began with the same record:
  // the merge goes on from the first row that is another.
  const prior = same ?? (first ? byFirst?.get(first) : undefined);
  let rows: Obj[];
  if (prior) {
    const shared = Math.min(raw.length, prior.raw.length);
    let from = 0;
    while (from < shared && raw[from] === prior.raw[from]) from += 1;
    // The rows after the changed ones are the ones held: the merge stops among them.
    let until = raw.length;
    const moved = raw.length - prior.raw.length;
    while (until > from && until - moved > from && raw[until - 1] === prior.raw[until - 1 - moved]) until -= 1;
    rows =
      from === raw.length && raw.length === prior.raw.length
        ? prior.rows
        : mergeToolRowsFrom(prior.rows, raw, from, { until, moved });
  } else {
    rows = mergeToolRows(raw);
  }
  const made: ViewRows = { units: held.units, loose: last, raw, rows };
  viewRowsCache.set(run, made);
  if (first) byFirst?.set(first, made);
  return rows;
}

/** `fields`: an object section that owns several fields, replaced as a whole (a field the value omits is removed).
 * `field`: a section that owns one field; JSON `null` removes it. */
type SectionDef =
  | { readonly stateKey: string; readonly fields: readonly string[] }
  | { readonly stateKey: string; readonly field: string };

const SECTIONS: Readonly<Record<string, SectionDef>> = {
  'thread/runtime/updated': {
    stateKey: 'runtime',
    fields: [
      'busy',
      'turnId',
      'commandBusy',
      'thinking',
      'spinner',
      'commandStatus',
      'progressHint',
      'activeTools',
      'clientHostPid',
      'toasts',
      'activeToolSummary',
      'toolMode',
      'setupChanged',
      'turnLoop',
    ],
  },
  'thread/route/updated': {
    stateKey: 'route',
    fields: [
      'sessionProvider',
      'sessionModel',
      'fast',
      'fastCapable',
      'effortAuto',
      'modelParameters',
      'selectedContextWindow',
      'effort',
      'provider',
      'model',
      'accountPin',
      'turnEffort',
      'effortOptions',
      'cwd',
      'sessionForkedFrom',
      'systemShell',
      'webSearchRoute',
      'autoClear',
    ],
  },
  'thread/context/updated': {
    stateKey: 'context',
    fields: [
      'contextPercent',
      'contextTokens',
      'contextDefaultPercent',
      'contextWindow',
      'displayContextWindow',
      'autoCompactTokenLimit',
      'stats',
      'rawContextWindow',
      'effectiveContextWindowPercent',
      'compactBoundaryTokens',
    ],
  },
  'thread/agents/updated': { stateKey: 'agents', fields: ['agentWorkers', 'agentJobs', 'agentScope'] },
  'thread/workflow/updated': {
    stateKey: 'workflow',
    fields: ['workflow', 'orchestrationMode', 'pendingWorkflowSwitch', 'pendingOrchestrationModeSwitch'],
  },
  'thread/approvals/updated': { stateKey: 'approvals', fields: ['toolApprovalResult', 'handoffQuestions'] },
  'thread/todo/updated': { stateKey: 'todo', field: 'todo' },
  'thread/goal/updated': { stateKey: 'goal', field: 'goal' },
  'thread/quotaResume/updated': { stateKey: 'quotaResume', field: 'quotaResume' },
  'thread/shellJobs/updated': { stateKey: 'shellJobs', field: 'shellJobs' },
  'thread/workspace/updated': { stateKey: 'workspace', field: 'workspace' },
  'thread/promptRestore': { stateKey: 'promptRestore', field: 'promptRestore' },
  'thread/pendingUndo/updated': { stateKey: 'pendingUndo', field: 'pendingUndo' },
  'thread/undoScope/updated': { stateKey: 'undoScope', field: 'undoScope' },
  'thread/damage/updated': { stateKey: 'damage', field: 'damage' },
  'thread/providerAccount/changed': { stateKey: 'providerAccountChange', field: 'providerAccountChange' },
  'thread/remote/updated': { stateKey: 'remoteEnabled', field: 'remoteEnabled' },
  'thread/setupUiRequest/updated': { stateKey: 'setupUiRequest', field: 'setupUiRequest' },
  // A group room log's view while the room runs (`{ busy, toolApproval?, typing?, deciding?, handoffQuestions? }`, Node's
  // `decorateRoomSnapshot`): not a field of its own, laid over the log's fields by `desktopSessionState`. The core sends it
  // with the row it landed with (`item/completed.roomView`) or alone when no row changes; the typing row is the core's, drawn
  // as supplied.
  'thread/roomView/updated': { stateKey: 'roomView', field: 'roomView' },
};

/** The shell-job status with no job (shell-jobs-poller.ts's empty status). */
const emptyShellJobs = (): Json => ({ count: 0, elapsedLabel: '', jobs: [], finished: [] });

/** Up-arrow recall holds at most this many prompts (`PROMPT_HISTORY_LIMIT`). */
const PROMPT_HISTORY_LIMIT = 50;
const collapse = (text: string): string => text.replace(/\s+/g, ' ').trim();

/** `thread/promptHistory/updated`: `added` puts the prompt first, replacing an entry of the same whitespace-collapsed text, and
 * keeps the newest 50; `replaced` is the whole list. The list is the core's, over the whole transcript, never derived from the
 * resumed rows (a window shorter than the transcript). */
function promptHistoryOf(held: unknown, change: Obj): Json[] {
  if (change.kind === 'replaced') return Array.isArray(change.prompts) ? change.prompts : [];
  if (change.kind !== 'added' || typeof change.prompt !== 'string') return Array.isArray(held) ? (held as Json[]) : [];
  const key = collapse(change.prompt);
  const rest = (Array.isArray(held) ? (held as Json[]) : []).filter(
    (p) => typeof p !== 'string' || collapse(p) !== key
  );
  return [change.prompt, ...rest].slice(0, PROMPT_HISTORY_LIMIT);
}

/** Applies one section value to the field record (a new record; `fields` is never mutated). */
function withSection(fields: Readonly<Obj>, def: SectionDef, value: Json | undefined): Obj {
  const next: Obj = { ...fields };
  if ('field' in def) {
    if (value === undefined || value === null) delete next[def.field];
    else next[def.field] = value;
    return next;
  }
  const v = asObj(value);
  for (const f of def.fields) {
    if (v[f] === undefined) delete next[f];
    else next[f] = v[f] as Json;
  }
  return next;
}

/** `fields` with the `roomView` a notification carries beside its own payload; `fields` itself when it carries none. */
function withRoomViewField(fields: Readonly<Obj>, roomView: Json | undefined): Readonly<Obj> {
  return roomView === undefined ? fields : withSection(fields, SECTIONS['thread/roomView/updated']!, roomView);
}

/** `fold.items` holds one row per item; the transcript the UI reads merges runs of tool rows into aggregate cards. The merge is
 * memoized on the identity of the (never mutated) row array and the row a live text is drawn after, so a render that changed
 * nothing costs nothing. */
interface Merged {
  rows: Obj[];
  follows: Json | undefined;
}
const transcriptCache = new WeakMap<readonly Obj[], Merged>();
/** A row array not merged yet, by the array: the merged transcript of an earlier one it holds the same rows as before
 *  `from`. However many notifications changed rows since that transcript was read, the next read merges once, from there. */
const transcriptOwed = new WeakMap<
  readonly Obj[],
  { held: Merged; from: number; same?: { until: number; moved: number } }
>();
function transcriptOf(items: readonly Obj[], follows: Json | undefined): Obj[] {
  const cached = transcriptCache.get(items);
  if (cached && cached.follows === follows) return cached.rows;
  const owed = cached ? { held: cached, from: items.length, same: undefined } : transcriptOwed.get(items);
  let rows: Obj[];
  if (!owed) rows = mergeToolRows(items, follows);
  else if (owed.held.follows === follows)
    rows = mergeToolRowsFrom(owed.held.rows, items, owed.from, owed.same, follows);
  else {
    // A live text begun or ended cuts or joins the run at the row it is drawn after: the merge goes on from there.
    const cut = (id: Json | undefined): number => {
      let at = id == null ? -1 : items.length - 1;
      while (at >= 0 && items[at]?.id !== id) at -= 1;
      return at < 0 ? items.length : at;
    };
    const from = Math.min(owed.from, cut(owed.held.follows), cut(follows));
    rows = mergeToolRowsFrom(owed.held.rows, items, from, undefined, follows);
  }
  transcriptOwed.delete(items);
  transcriptCache.set(items, { rows, follows });
  return rows;
}
/** `next` holds the rows of `prior` before `from`: its transcript is owed from the one `prior` has, or is owed from.
 *  `same`: from `until` to its end `next` holds the rows `prior` held `moved` places earlier (a change inside the list);
 *  it serves a merge made from `prior`'s own transcript, not one owed across several changes. */
function oweTranscript(
  prior: readonly Obj[],
  next: readonly Obj[],
  from: number,
  same?: { until: number; moved: number }
): void {
  const merged = transcriptCache.get(prior);
  const owed = merged ? undefined : transcriptOwed.get(prior);
  if (merged) transcriptOwed.set(next, { held: merged, from, ...(same ? { same } : {}) });
  else if (owed) transcriptOwed.set(next, { held: owed.held, from: Math.min(owed.from, from) });
}

/** The most rows a subscribed thread's fold holds while rows keep arriving: the desktop's largest transcript read (main/ipc-validation.ts
 * TRANSCRIPT_WINDOW_MAX_ITEMS), so a thread followed for long keeps a bounded window. A row past it drops the oldest, and the fold
 * says older rows exist (`transcriptHasOlder`), which paging reads back as it reads rows above any window. */
export const FOLD_MAX_ITEMS = 8_192;

/** `items` with `row` in the place of the row of its id, or else at `place` (-1: after them all); `at` is where it went. */
function upsert(items: readonly Obj[], row: Obj, place = -1): { items: Obj[]; at: number } {
  let at = items.length - 1;
  while (at >= 0 && items[at]?.id !== row.id) at--;
  if (at < 0 && place >= 0) return { items: [...items.slice(0, place), row, ...items.slice(place)], at: place };
  if (at < 0) return { items: [...items, row], at: items.length };
  const next = items.slice();
  next[at] = row;
  return { items: next, at };
}

/** `items` with each of `rows` upserted, together at `place` when none is held; `from`: the first that changed. */
function upsertAll(
  items: readonly Obj[],
  rows: readonly Obj[],
  place: number
): { items: readonly Obj[]; from: number } {
  let upserted = items;
  let from = items.length;
  rows.forEach((row, index) => {
    const placed = upsert(upserted, row, place < 0 ? -1 : place + index);
    upserted = placed.items;
    from = Math.min(from, placed.at);
  });
  return { items: upserted, from };
}

/** A fold of no window with `rows` upserted (`upsertAll`), its oldest rows dropped past `FOLD_MAX_ITEMS`. */
function withRows(s: SessionFold, rows: readonly Obj[], place: number): SessionFold {
  const { items: upserted, from } = upsertAll(s.items, rows, place);
  const structureRevision = s.structureRevision + 1;
  const drop = upserted.length - FOLD_MAX_ITEMS;
  if (drop <= 0) {
    // The transcript is merged on from the one held, when it is next read (a frame's publication): the cards before
    // the first row that changed are not made again, and a run of notifications between two reads is one merge.
    oweTranscript(s.items, upserted, from);
    return { ...s, items: upserted, structureRevision };
  }
  // The dropped rows' items go with them: the window begins at the item of the first row kept.
  const items = upserted.slice(drop);
  const coreItems = s.coreItems ?? [];
  const first = coreItems.indexOf(rowItems.get(items[0]!) ?? '');
  return {
    ...s,
    items,
    structureRevision,
    coreItems: first > 0 ? coreItems.slice(first) : coreItems,
    history: 'older',
  };
}

/** The id of the newest row held (null: none). */
const rowBefore = (items: readonly Obj[]): Json => (items.at(-1)?.id as Json | undefined) ?? null;
/** The id of the newest row of `items` the transcript draws (null: none): the row a live text is drawn after. */
function drawnRowBefore(items: readonly Obj[]): Json {
  let at = items.length - 1;
  for (let row = items[at]; row?.kind === 'tool' && isTranscriptUndrawnToolRow(row); row = items[at]) at -= 1;
  return (items[at]?.id as Json | undefined) ?? null;
}
/** The row the live text is drawn after once it paints (`textPaints`): a text of only whitespace or markers draws no
 *  row, so the calls on either side of it stay on one card. */
const drawnFollows = (live: Live | null): Json | undefined =>
  live && (textPaints(live.lines) || textPaints(live.rest)) ? live.identity.follows : undefined;

/** Where in `rows`, the newest rows of `shown`, the row of the live text goes when it is live no more and no row of it is
 *  held: before the first call shown since the text began, where its record stands (the text is told ended after calls
 *  that began after it); -1, after them all, when none came or the row it followed is gone. */
function settledPlace(shown: readonly Obj[], rows: readonly Obj[], live: Live): number {
  const follows = live.after;
  let begin = 0;
  if (follows !== null) {
    let at = shown.length - 1;
    while (at >= 0 && shown[at]?.id !== follows) at -= 1;
    if (at < 0) return -1;
    begin = Math.max(0, at + 1 - (shown.length - rows.length));
  }
  for (let at = begin; at < rows.length; at += 1) if (rows[at]?.kind === 'tool') return at;
  return -1;
}

/** The place in `rows` of the row with `id`, looked for from the newest on; -1 when none has it. */
function placeOfRow(rows: readonly Obj[], id: unknown): number {
  let at = rows.length - 1;
  while (at >= 0 && rows[at]?.id !== id) at -= 1;
  return at;
}

/** `live` once `items` are shown, of which the rows of `prior` that went are gone: a text begun after one of those (a call
 *  withdrawn, a text its message left out) stands after the nearest row above it that stays, else after the first
 *  `stored` rows. Without its place, the calls after it would be drawn above it. */
function anchored(live: Live, prior: readonly Obj[], items: readonly Obj[], stored: number): Live {
  const { follows } = live.identity;
  let above = placeOfRow(prior, live.after);
  if (above < 0) return live;
  let at = placeOfRow(items, live.after);
  if (at >= 0 && (follows === null || placeOfRow(items, follows) >= 0)) return live;
  while (at < 0 && above > 0) {
    above -= 1;
    at = placeOfRow(items, prior[above]?.id);
  }
  const shown = items.slice(0, at < 0 ? stored : at + 1);
  return { ...live, after: rowBefore(shown), identity: { ...live.identity, follows: drawnRowBefore(shown) } };
}

/** The place of the rows `item` folds to: a live text that ends is placed by `settledPlace`. */
function placeOf(s: SessionFold, rows: readonly Obj[], item: Obj, method: string): number {
  const ending = method === 'item/completed' && item.type === 'agentMessage' && s.live?.id === item.id;
  return ending && s.live ? settledPlace(s.items, rows, s.live) : -1;
}

/** The queue as clients hold it, Node's projection of a queue entry (`session-state-projection.mjs:33-49`): `id`, `submittedAt`,
 * `text` and `displayText` (the same shown text), `mode`, `priority`, the sender's source fields and the images. A queued entry is
 * named by the submission it answers (Node's `makeQueueEntry` id), which the core carries as `clientSubmissionId` beside its own
 * queue id; its `submittedAt` is the core's `enqueuedAt`. */
function queueOf(queued: Json | undefined): Json[] {
  if (!Array.isArray(queued)) return [];
  return queued.map((row) => {
    // Only the core's queue rows (they carry `enqueuedAt`) are projected; a row already in the projected shape stays as it is.
    if (!isObj(row) || !('enqueuedAt' in row)) return row;
    const { clientSubmissionId, enqueuedAt, id, text, mode, priority, images, ...source } = row;
    const shown = typeof text === 'string' ? text : '';
    return {
      id: typeof clientSubmissionId === 'string' && clientSubmissionId ? clientSubmissionId : id,
      submittedAt: enqueuedAt,
      text: shown,
      displayText: shown,
      mode: mode || 'prompt',
      priority: priority || 'next',
      ...source,
      ...(Array.isArray(images) && images.length ? { images } : {}),
    };
  });
}

function fieldsOfState(state: Obj): Obj {
  let fields: Obj = {};
  for (const def of Object.values(SECTIONS)) fields = withSection(fields, def, state[def.stateKey]);
  if (typeof state.title === 'string') fields.desktopSessionTitle = state.title;
  if (Array.isArray(state.promptHistoryList)) fields.promptHistoryList = state.promptHistoryList;
  fields.queued = queueOf(state.queued);
  return fields;
}

/** The rows a notification folds `item` to. A reply that completes blank has none, as after a reload: the core stores no row
 *  of whitespace, and completes a live reply that way only to end its live row. `thought`: the thinking in progress, whose
 *  row keeps the text it streamed. */
function notifiedRows(n: JsonRpcNotification, item: Obj, thought: Thought | null): Obj[] {
  const blank = item.type === 'agentMessage' && typeof item.text === 'string' && !/\S/.test(item.text);
  if (n.method === 'item/completed' && blank) return [];
  const rows = itemRows(item);
  if (thought && thought.id === item.id) for (const row of rows) keepWholeThought(row, thought);
  if (item.type === 'roomRow') return rows;
  const turnId = typeof asObj(n.params).turnId === 'string' ? String(asObj(n.params).turnId) : '';
  if (!turnId) return rows;
  for (const row of rows) {
    if (row.turnId === undefined) row.turnId = turnId;
  }
  return rows;
}

/** The live text of an `agentMessage` item begun after `before`: the row it settles as, without its text. */
function liveOf(item: Obj, row: Obj, before: readonly Obj[]): Live {
  const { text, ...identity } = row;
  return {
    id: String(item.id),
    identity: {
      ...identity,
      kind: 'assistant',
      streaming: true,
      textEpoch: newTextEpoch(),
      follows: drawnRowBefore(before),
    },
    ...splitLive(typeof text === 'string' ? text : ''),
    after: rowBefore(before),
  };
}

const withLive = (s: SessionFold, live: Live | null): SessionFold => ({
  ...s,
  live,
  ...(!s.partialShown && live && showsPartial(live) ? { partialShown: true } : {}),
});

/** `s` with its live text among the rows, where its record will stand, and no text live. A text of only whitespace is
 *  stored as no row (`notifiedRows`), and one a record shows already has its row. */
function withLiveHeld(s: SessionFold): SessionFold {
  const { live } = s;
  if (!live) return s;
  const text = live.lines + live.rest;
  if (!/\S/.test(text) || (s.held && shownIn(s.held, live.id))) return withLive(s, null);
  const { streaming: _streaming, textEpoch: _epoch, follows: _follows, ...identity } = live.identity;
  const row: Obj = { ...identity, text };
  rowItems.set(row, live.id);
  provisionalRows.add(row);
  if (s.held) {
    const prior = s.loose ?? [];
    const loose = upsertAll(prior, [row], settledPlace(s.items, prior, live)).items;
    return { ...withHeld(s, s.held, loose, false, NO_POSITIONS), live: null };
  }
  const holds = { ...s, live: null, coreItems: holding(s.coreItems ?? [], { id: live.id }) };
  return withRows(holds, [row], settledPlace(s.items, s.items, live));
}

/** `s` as `method` finds it: when it begins another text than the live one, that one is held (`withLiveHeld`). The core
 *  settles a text before the next begins, and tells its row late, or, to a positioned subscription, with its record alone. */
function beforeText(s: SessionFold, method: string, p: Obj): SessionFold {
  if (!s.live) return s;
  if (method === 'item/agentMessage/delta') return String(p.itemId) === s.live.id ? s : withLiveHeld(s);
  if (method !== 'item/started') return s;
  const item = asObj(p.item);
  if (item.type !== 'agentMessage' || String(item.id) === s.live.id) return s;
  return s.held && shownIn(s.held, item.id) ? s : withLiveHeld(s);
}

/** `s` with the thinking `method` tells of: begun, or grown by a delta; undefined when it tells of none. The text it began
 *  behind is held as it says its first word (`withLiveHeld`): the thought stands after it. */
function withThinking(s: SessionFold, method: string, p: Obj): SessionFold | undefined {
  const at = (thought: Thought): SessionFold => ({
    ...(thought.said && s.live?.id === thought.behind ? withLiveHeld(s) : s),
    thought,
  });
  if (method === 'item/reasoning/textDelta') {
    const id = String(p.itemId);
    const delta = typeof p.delta === 'string' ? p.delta : '';
    const { thought } = s;
    if (thought?.id !== id) return at(thoughtOf(id, delta, p.turnId, s.live?.id));
    return at({ ...thought, text: thought.text + delta, said: thought.said || /\S/.test(delta) });
  }
  const item = asObj(p.item);
  if (method !== 'item/started' || item.type !== 'reasoning') return undefined;
  const begun = at(thoughtOf(String(item.id), thoughtText(item), p.turnId, s.live?.id));
  // The item is held from here on, as one with a row is.
  return s.held ? begun : { ...begun, coreItems: holding(begun.coreItems ?? [], item) };
}

/** `s` without the row that holds the text `id` (`withLiveHeld`), and that text: a core up to 1.5.9, which a phone or another
 *  PC's app may still be connected to, goes on with the text it had begun before a thought. */
function resumed(s: SessionFold, id: string): { s: SessionFold; text: string } {
  const row = s.items[placeOfRow(s.items, id)];
  if (!row || !isHeldText(row)) return { s, text: '' };
  const loose = (s.loose ?? []).filter((held) => held !== row);
  const left = s.held
    ? withHeld(s, s.held, loose, false, NO_POSITIONS)
    : withoutItems(s, (held) => held === row, s.live);
  return { s: left, text: String(row.text) };
}

/** `s` as `method` leaves its thinking: none once its item ends, or its turn, or the history it stood in. */
function thinkingEnded(s: SessionFold, method: string, p: Obj): SessionFold {
  if (method === 'turn/started' || method === 'turn/completed' || method === 'thread/historyReset')
    return withoutThought(s, () => true);
  return method === 'item/completed' ? withoutThought(s, (id) => id === asObj(p.item).id) : s;
}
const withoutThought = (s: SessionFold, ended: (id: string) => boolean): SessionFold =>
  s.thought && ended(s.thought.id) ? { ...s, thought: null } : s;

/** Removes rows matching `drop` from a non-positioned fold, updating transcript cache and `coreItems`. */
function withoutItems(s: SessionFold, drop: (row: Obj) => boolean, live: Live | null): SessionFold {
  let first = -1;
  const removedItemIds = new Set<string>();
  const kept: Obj[] = [];
  for (let i = 0; i < s.items.length; i += 1) {
    const row = s.items[i];
    if (!row) continue;
    if (drop(row)) {
      if (first < 0) first = i;
      const itemId = rowItems.get(row);
      if (itemId !== undefined) removedItemIds.add(itemId);
    } else {
      kept.push(row);
    }
  }
  if (first < 0) return live === s.live ? s : withLive(s, live);
  for (const row of kept) {
    const itemId = rowItems.get(row);
    if (itemId !== undefined) removedItemIds.delete(itemId);
  }
  oweTranscript(s.items, kept, first);
  const coreItems =
    s.coreItems && removedItemIds.size > 0 ? s.coreItems.filter((id) => !removedItemIds.has(id)) : s.coreItems;
  return {
    ...s,
    items: kept,
    coreItems,
    live: live && anchored(live, s.items, kept, 0),
    structureRevision: s.structureRevision + 1,
  };
}
const withField = (s: SessionFold, key: string, value: Json | undefined): SessionFold => {
  const fields: Obj = { ...s.fields };
  if (value === undefined) delete fields[key];
  else fields[key] = value;
  return { ...s, fields };
};

/** Rows of the snapshot's items, yielding every `ITEMS_PER_STEP` so a long transcript folds in budgeted turns. The merged transcript
 * is built in steps too and cached before the state is returned, so the first read does not pay for it. */
const ITEMS_PER_STEP = 16;

/** The reply a snapshot tells as streaming, and how many of its rows came before it. */
interface Streaming {
  readonly item: Obj;
  readonly row: Obj;
  readonly after: number;
}
/** `streaming` among `items` once something follows it: a text whose record is still to come stands as the row the feed left
 *  it (`withLiveHeld`). */
function holdStreamed(items: Obj[], { item, row, after }: Streaming): void {
  if (!/\S/.test(String(row.text))) return;
  rowItems.set(row, String(item.id));
  provisionalRows.add(row);
  items.splice(after, 0, row);
}
function* initialSteps(snapshot: Json): Generator<void, SessionFold, void> {
  const p = asObj(snapshot);
  const source = Array.isArray(p.items) ? p.items : [];
  const items: Obj[] = [];
  const coreItems: string[] = [];
  let streaming: Streaming | null = null;
  let thought: Thought | null = null;
  for (let i = 0; i < source.length; i++) {
    const item = asObj(source[i]);
    const id = typeof item.id === 'string' ? item.id : undefined;
    if (id !== undefined) coreItems.push(id);
    if (isLiveThought(item)) {
      const behind = streaming ? String(streaming.item.id) : undefined;
      thought = thoughtOf(String(id), thoughtText(item), asObj(item.meta).turnId, behind);
      if (streaming && thought.said) {
        holdStreamed(items, streaming);
        streaming = null;
      }
      continue;
    }
    // The reply the turn is streaming (the core's in-progress item, its text so far) is the live row `item/started` and its deltas
    // made, not a settled row: a snapshot taken mid-stream folds to the state the live feed had, and the next delta extends it.
    const row = item.type === 'agentMessage' && asObj(item.meta).status === 'inProgress' ? rowOf(item) : null;
    if (row) {
      if (streaming) holdStreamed(items, streaming);
      streaming = { item, row, after: items.length };
    } else {
      // A window's records are its units: a text beside them has settled ahead of its own.
      const provisional =
        isProvisionalToolItem(item, 'snapshot') || (p.window !== undefined && item.type === 'agentMessage');
      for (const folded of rowsOf(item)) {
        if (id !== undefined) rowItems.set(folded, id);
        if (provisional) provisionalRows.add(folded);
        items.push(folded);
      }
    }
    if (i % ITEMS_PER_STEP === ITEMS_PER_STEP - 1) yield;
  }
  let shown: readonly Obj[] = items;
  let window: Pick<SessionFold, 'held' | 'loose' | 'coreItems'> = { coreItems };
  if (p.window !== undefined) {
    const held = windowChanged(undefined, p.window, ownRow);
    const loose = unshown(held, items);
    shown = positionedItems(held, loose).items;
    window = { held, loose };
  }
  // The text follows the newest row shown that the snapshot did not list after it: a window's records stand above it.
  const later = new Set(streaming ? items.slice(streaming.after) : []);
  const live = streaming
    ? liveOf(streaming.item, streaming.row, later.size ? shown.filter((row) => !later.has(row)) : shown)
    : null;
  const follows = drawnFollows(live);
  transcriptCache.set(shown, { rows: yield* mergeToolRowsSteps(shown, undefined, follows), follows });
  // Node's store begins at 0 (initial-state.mjs:18) and a snapshot's rows enter it as one structure change (transcript-store.mjs:74,
  // a restore's `replaceItems`; a new task's first row is a push, frame-batched-store.mjs:37): a snapshot with rows is revision 1.
  // `origin` is a fresh object for each snapshot and is never replaced by a later step (`SessionFold.origin`).
  const fold: SessionFold = {
    sessionId: String(asObj(p.thread).id ?? ''),
    items: shown,
    fields: fieldsOfState(asObj(p.state)),
    live: null,
    thought,
    structureRevision: shown.length ? 1 : 0,
    frames: 0,
    framedRevision: shown.length ? 1 : 0,
    origin: {},
    history: p.hasOlder === true ? 'older' : 'held',
    generation: 0,
    ...window,
  };
  return live ? withLive(fold, live) : fold;
}

export const sessionReducer: ThreadReducer<SessionFold> = {
  initial(snapshot: Json): SessionFold {
    const steps = initialSteps(snapshot);
    for (;;) {
      const r = steps.next();
      if (r.done) return r.value;
    }
  },
  initialSteps,

  apply(prior: SessionFold, n: JsonRpcNotification): SessionFold {
    const p = asObj(n.params);
    const section = SECTIONS[n.method];
    if (section) return { ...prior, fields: withSection(prior.fields, section, p.value) };
    const thinking = withThinking(prior, n.method, p);
    if (thinking) return thinking;
    const thought = prior.thought ?? null;
    const s = beforeText(thinkingEnded(prior, n.method, p), n.method, p);
    if (s.held) {
      const positioned = applyPositioned(s, s.held, n, thought);
      if (positioned) return positioned;
    }
    switch (n.method) {
      case 'thread/promptHistory/updated':
        return withField(s, 'promptHistoryList', promptHistoryOf(s.fields.promptHistoryList, asObj(p.value)));
      case 'thread/queue/changed':
        return withField(s, 'queued', queueOf(p.queued));
      case 'thread/name/updated':
        return withField(s, 'desktopSessionTitle', typeof p.title === 'string' ? p.title : undefined);
      case 'thread/goal/cleared':
        return withField(s, 'goal', undefined);
      case 'thread/frame':
        return {
          ...s,
          frames: (s.frames ?? 0) + 1,
          framedRevision: (s.framedRevision ?? 0) + (p.structureChanged === true ? 1 : 0),
        };
      case 'turn/started':
      case 'turn/completed':
        return withoutItems(s, (row) => provisionalRows.has(row), null);
      case 'item/started':
      case 'item/completed': {
        const item = asObj(p.item);
        // The texts the item's record took and tells no row of go with it.
        const taken = new Set<unknown>(Array.isArray(p.texts) ? p.texts : []);
        const ends = (s.live?.id === item.id && n.method === 'item/completed') || taken.has(s.live?.id);
        const live = ends ? null : s.live;
        if (n.method === 'item/completed' && isWithdrawnItem(item)) {
          const targetId = String(item.id);
          const cleaned = withoutItems(s, (row) => row.id === item.id || rowItems.get(row) === targetId, live);
          if (cleaned.coreItems?.includes(targetId)) {
            return { ...cleaned, coreItems: cleaned.coreItems.filter((id) => id !== targetId) };
          }
          return cleaned;
        }
        const rows = notifiedRows(n, item, thought);
        const [row] = rows;
        // After a compaction the core sends each row of its window again, archived (`show_archived`). A row this store does not
        // hold lies above its tail window, older than the divider; appended, it showed below the divider, inside the current turn.
        // Node dims only the rows its store holds (`archiveItemsForCompaction`); paging reads the older ones, already archived.
        if (row?.archived === true && !s.items.some((held) => held.id === row.id)) return s;
        // The item is held from here on, whatever it folds to below: every later return starts from `held`.
        const coreItems = holding(s.coreItems ?? [], item);
        const held = coreItems === s.coreItems ? s : { ...s, coreItems };
        const goes = (shown: Obj): boolean => taken.has(rowItems.get(shown));
        if (row === undefined) {
          return withoutItems(held, (shown) => goes(shown) || (isHeldText(shown) && shown.id === item.id), live);
        }
        if (item.type === 'agentMessage' && n.method === 'item/started') {
          return withLive(held, liveOf(item, row, s.items));
        }
        ownNotifiedRows(rows, item, n.method);
        // A room log's row and the view that landed with it are one revision: the view rides on the row's notification
        // (`roomView`), so both are folded here, before any subscriber is told.
        const viewed = withRoomViewField(s.fields, p.roomView);
        const next = { ...withRows(held, rows, placeOf(s, s.items, item, n.method)), live, fields: viewed };
        return taken.size ? withoutItems(next, goes, live) : next;
      }
      case 'item/agentMessage/delta': {
        const id = String(p.itemId);
        const delta = typeof p.delta === 'string' ? p.delta : '';
        const turnId = typeof p.turnId === 'string' && p.turnId ? p.turnId : '';
        if (s.live?.id === id) {
          const base =
            turnId && !s.live.identity.turnId ? { ...s.live, identity: { ...s.live.identity, turnId } } : s.live;
          return withLive(s, appendLive(base, delta));
        }
        const { s: left, text } = resumed(s, id);
        return withLive(left, {
          id,
          identity: {
            id,
            kind: 'assistant',
            streaming: true,
            ...(turnId ? { turnId } : {}),
            textEpoch: newTextEpoch(),
            follows: drawnRowBefore(left.items),
          },
          ...splitLive(text + delta),
          after: rowBefore(left.items),
        });
      }
      case 'thread/historyReset': {
        // `hasOlder` speaks of the core's own window (mutation.rs `history_reset`), which may reach further back than this
        // one. A clear leaves nothing anywhere, so it is this window's answer too. A rewind keeps the items up to its boundary:
        // with the boundary inside this window the window begins where it did, and what lies above it is what the fold
        // already said, or what the core says is older still; with the boundary above this window everything held goes and
        // what the rewind kept is above it.
        const held = s.coreItems;
        const boundary = p.fromItemId === undefined ? undefined : String(p.fromItemId);
        const kept = boundary === undefined || !held ? 0 : boundaryItem(s, held, boundary) + 1;
        const above = boundary !== undefined && (kept === 0 ? held !== undefined : s.history === 'older');
        const reset: SessionFold = {
          ...s,
          live: null,
          history: p.hasOlder === true || above ? 'older' : 'held',
          generation: (s.generation ?? 0) + 1,
          ...(p.reason === 'clear' ? { clears: (s.clears ?? 0) + 1 } : {}),
        };
        // A fold that names no core items (one built outside this reducer) is cut where its rows name the boundary.
        if (!held) {
          const at = p.fromItemId === undefined ? -1 : s.items.findIndex((r) => r.id === p.fromItemId);
          if (p.fromItemId !== undefined && at < 0) return reset;
          return { ...reset, items: s.items.slice(0, at + 1), structureRevision: s.structureRevision + 1 };
        }
        // The items past the boundary are no longer the thread's. One cut, at a core item, takes them and their rows; a
        // boundary the fold does not hold lies above its window, and nothing it holds stays.
        const order = new Map(held.map((id, at) => [id, at]));
        let rows = s.items.length;
        while (rows > 0 && (order.get(rowItems.get(s.items[rows - 1]!) ?? '') ?? -1) >= kept) rows--;
        return {
          ...reset,
          items: s.items.slice(0, rows),
          structureRevision: s.structureRevision + 1,
          coreItems: held.slice(0, kept),
        };
      }
      default:
        return s;
    }
  },

  requestBook: () => new QuestionBook(),
};

/** The id the card of `request` shows, the one its `toolApprovalResult` names. */
function cardIdOf(request: ServerRequest): string {
  const card = approvalCard(request);
  return (typeof card.id === 'string' && card.id) || String(request.id);
}

/** `toolApprovalResult` for `resolution` (state.rs `approval_result`): how the request whose card shows `id` ended. */
function approvalResultOf(id: string, resolution: Obj): Obj | undefined {
  const kind = typeof resolution.kind === 'string' ? resolution.kind : '';
  if (!kind) return undefined;
  const at = typeof resolution.at === 'number' && Number.isFinite(resolution.at) ? resolution.at : 0;
  if (kind === 'decided') {
    const decision = asObj(resolution.decision);
    const out: Obj = {
      id,
      approved: decision.approved === true,
      device: typeof resolution.device === 'string' ? resolution.device : '',
      at,
    };
    if (Array.isArray(decision.answers)) out.answers = decision.answers as Json;
    if (typeof decision.reply === 'string') out.reply = decision.reply;
    return out;
  }
  if (kind === 'timedOut') return { id, approved: false, device: '', at, expired: true };
  if (kind === 'interrupted' || kind === 'cancelled') return { id, approved: false, device: '', at, interrupted: true };
  if (kind === 'withdrawn') return { id, approved: false, device: '', at, withdrawn: true };
  if (kind === 'unavailable') return { id, approved: false, device: '', at };
  return undefined;
}

/** A result that carries the answer (`answers`, `reply`) tells more than one of a core that sends neither. */
const toldAnswer = (result: Obj): boolean => result.answers !== undefined || result.reply !== undefined;

/** Whether a thread's own `toolApprovalResult` (`own`) has caught up with the one a resolution told (`resolved`): it is a later
 *  request's, or the same request's telling at least as much. */
function caughtUp(own: unknown, resolved: Obj): boolean {
  const result = asObj(own);
  if (typeof result.at === 'number' && typeof resolved.at === 'number' && result.at > resolved.at) return true;
  return result.id === resolved.id && (toldAnswer(result) || !toldAnswer(resolved));
}

// The texts an `ask_user` call returns (mixdog-tools state/ask_user.rs).
const ASK_USER_DISMISSED =
  'User closed the questions without answering. Proceed with your best judgment; ask again only if something new depends on it.';
const ASK_USER_NO_USER =
  'No user is available to answer in this session. Proceed with your best judgment and state the choices you made.';
const ASK_USER_CONTINUE = 'You can now continue with these answers in mind.';
const ASK_USER_MAX_TEXT = 4000;
/** The result of a call its turn's Stop closed (mixdog-agent interrupt.rs `INTERRUPTED_TOOL_RESULT`). */
const STOPPED_RESULT = 'Cancelled';

type AskUserAnswer = { readonly selected: readonly string[]; readonly text: string } | null;

/** One answer as `ask_user` takes it (`normalize_answers`): picks among the question's labels (one for a single choice, each
 *  once for a multiple one) and the trimmed typed text; none when it names another label, is too long, or says nothing. */
function askUserAnswer(question: Obj, given: unknown): AskUserAnswer {
  if (!isObj(given)) return null;
  const labels = (Array.isArray(question.options) ? question.options : []).map((option) => asObj(option).label);
  const picked = Array.isArray(given.selected) ? given.selected : [];
  if (!picked.every((label) => typeof label === 'string' && labels.includes(label))) return null;
  if (typeof given.text === 'string' && given.text.length > ASK_USER_MAX_TEXT) return null;
  const selected = (question.multi_select === true ? [...new Set(picked)] : picked.slice(0, 1)) as string[];
  const text = typeof given.text === 'string' ? given.text.trim() : '';
  return selected.length || text ? { selected, text } : null;
}

function askUserAnswersText(questions: readonly Obj[], answers: readonly AskUserAnswer[]): string {
  const parts = questions.map((question, at) => {
    const asked = JSON.stringify(String(question.question ?? ''));
    const answer = answers[at];
    if (!answer) return `${asked}=(no answer)`;
    const picked = answer.selected.length ? JSON.stringify(answer.selected.join(', ')) : '';
    const typed = answer.text ? `${JSON.stringify(answer.text)} (typed)` : '';
    return `${asked}=${[picked, typed].filter(Boolean).join(' + ')}`;
  });
  return `User has answered your questions: ${parts.join('; ')}. ${ASK_USER_CONTINUE}`;
}

/** The result an `ask_user` call returns for a decision on its questions (ask_user.rs `result_text`). */
export function askUserResultText(questions: readonly unknown[], decision: unknown): string {
  const asked = questions.map(asObj);
  const decided = asObj(decision);
  if (decided.approved !== true) return ASK_USER_DISMISSED;
  const given = Array.isArray(decided.answers) ? decided.answers : [];
  const answers = asked.map((question, at) => askUserAnswer(question, given[at]));
  const reply =
    typeof decided.reply === 'string' && decided.reply.length <= ASK_USER_MAX_TEXT ? decided.reply.trim() : '';
  const answered = answers.some(Boolean);
  if (!reply) return answered ? askUserAnswersText(asked, answers) : ASK_USER_DISMISSED;
  const lead = `User replied in chat: ${JSON.stringify(reply)}. `;
  return lead + (answered ? askUserAnswersText(asked, answers) : ASK_USER_CONTINUE);
}

/** What an `ask_user` call returns for how its request ended; undefined for an end this client does not know. */
function askUserEndText(questions: readonly Obj[], resolution: Obj): string | undefined {
  switch (resolution.kind) {
    case 'decided':
      return askUserResultText(questions, resolution.decision);
    case 'timedOut':
    case 'withdrawn':
      return ASK_USER_DISMISSED;
    case 'interrupted':
    case 'cancelled':
      return STOPPED_RESULT;
    case 'unavailable':
      return ASK_USER_NO_USER;
    default:
      return undefined;
  }
}

/** A question a thread shows that ended, until its call's record lands: the result the record will carry, or, `unknown`, an
 *  answer this client was told of without what it said (a core's `toolApprovalResult` without `answers` and `reply`). */
export interface HeldQuestion {
  readonly callId: string;
  readonly result: string;
  readonly unknown?: true;
}

/** An `ask_user` question from its offer until its call's record lands. */
interface Asked {
  readonly request: string;
  /** The thread that asks: its feed carries the call's record and its `toolApprovalResult`, and its transcript is the only
   *  one with the call (a room's log keeps chat rows, a sub-agent's top-level chat its own `agent` call and task result). */
  readonly thread: string;
  /** The thread that shows the card (`approvalSurface`). */
  readonly surface: string;
  readonly callId: string;
  /** The card's id, the one `toolApprovalResult` names. */
  readonly card: string;
  readonly questions: readonly Obj[];
  /** In `pendingServerRequests`: what ends it is the core's resolution, not a result its thread shows meanwhile. */
  held: boolean;
  end?: HeldQuestion;
}

/** How the asking thread's `toolApprovalResult` says the question ended. */
function askUserResultEnd(asked: Asked, result: Obj): HeldQuestion {
  const { callId } = asked;
  if (result.interrupted === true) return { callId, result: STOPPED_RESULT };
  if (result.approved !== true) return { callId, result: ASK_USER_DISMISSED };
  if (!toldAnswer(result)) return { callId, result: '', unknown: true };
  const decision = { approved: true, answers: result.answers, reply: result.reply };
  return { callId, result: askUserResultText(asked.questions, decision) };
}

/** Whether `items` hold the record of call `callId`: its row with its result. */
function recordsCall(items: readonly Obj[], callId: string): boolean {
  return items.some((row) => row.kind === 'tool' && row.callId === callId && 'result' in row);
}

const requestKey = (id: RequestId): string => JSON.stringify(id);
const NO_HELD: readonly HeldQuestion[] = [];
/** Browser approvals render through their own card (`BrowserApprovalHost`), never `toolApproval`. */
const BROWSER_APPROVAL_METHOD = 'item/browser/requestApproval';

/** The session projection's `RequestBook`. Each `ask_user` question is kept by the thread that asks it and its call, with one
 *  end, shown in that thread's transcript, the one that has the call, until a fold of that thread holds the call's record, or
 *  until the thread is forgotten (the client follows it no longer, or did not when the request ended). The end is the richest
 *  told: the core's resolution or this client's accepted answer (both the call's result itself); for a request the client no
 *  longer holds (a closed socket's), the asking thread's `toolApprovalResult`; a poorer one never replaces it. Every fold of a
 *  thread, a snapshot's and a resync's alike, shows the ends it shows when it is committed, whatever the fold before it held.
 *  Beside it, the `toolApprovalResult` a resolution told is shown on the thread that asked until its own catches up, and a
 *  thread that showed the card of another thread's request is told how that card ended until the next one it showed ends. */
class QuestionBook implements RequestBook<SessionFold> {
  /** By the asking thread and the call. */
  private readonly asked = new Map<string, Asked>();
  /** The key in `asked` of each request (`requestKey`). */
  private readonly requests = new Map<string, string>();
  /** By the thread that asked. */
  private readonly resolved = new Map<string, Obj>();
  /** By the thread that showed the card, when another thread asked. */
  private readonly cardEnds = new Map<string, Obj>();
  /** The ends each thread was last shown, so an unchanged list keeps its identity. */
  private readonly shownOn = new Map<string, readonly HeldQuestion[]>();
  private readonly dirty = new Set<string>();

  offered(request: ServerRequest): void {
    const asked = this.ask(request);
    if (asked) asked.held = true;
  }

  ended(requestId: RequestId, request: ServerRequest | undefined, resolution: Json, own: boolean): void {
    if (request?.method === BROWSER_APPROVAL_METHOD) return;
    const told = asObj(resolution);
    const key = this.requests.get(requestKey(requestId));
    const asked = (key === undefined ? undefined : this.asked.get(key)) ?? (request && this.ask(request));
    // The core's word on how it ended, which a client's own accepted answer is not.
    const thread = request ? asObj(request.params).threadId : asked?.thread;
    const surface = request ? approvalSurface(request) : asked?.surface;
    const result = own ? undefined : approvalResultOf(request ? cardIdOf(request) : (asked?.card ?? ''), told);
    if (result && typeof thread === 'string') {
      this.resolved.set(thread, result);
      this.dirty.add(thread);
      if (surface !== undefined && surface !== thread) {
        this.cardEnds.set(surface, result);
        this.dirty.add(surface);
      }
    }
    if (!asked) return;
    asked.held = false;
    const text = askUserEndText(asked.questions, told);
    if (text !== undefined) this.end(asked, { callId: asked.callId, result: text });
  }

  dropped(requests: readonly ServerRequest[]): void {
    for (const request of requests) {
      const key = this.requests.get(requestKey(request.id));
      const asked = key === undefined ? undefined : this.asked.get(key);
      if (asked) asked.held = false;
    }
  }

  folded(threadId: string, state: SessionFold): SessionFold {
    const result = asObj(state.fields.toolApprovalResult);
    for (const asked of this.asked.values())
      if (asked.thread === threadId && !asked.held && result.id === asked.card)
        this.end(asked, askUserResultEnd(asked, result));
    return this.shown(threadId, state);
  }

  shown(threadId: string, state: SessionFold): SessionFold {
    for (const [key, asked] of this.asked)
      if (asked.thread === threadId && recordsCall(state.items, asked.callId)) this.remove(key, asked);
    let resolved = this.resolved.get(threadId);
    if (resolved && caughtUp(state.fields.toolApprovalResult, resolved)) {
      this.resolved.delete(threadId);
      resolved = undefined;
    }
    const cardEnd = this.cardEnds.get(threadId);
    const held = this.heldOn(threadId);
    if (
      state.resolvedApproval === resolved &&
      state.shownApprovalResult === cardEnd &&
      (state.heldQuestions ?? NO_HELD) === held
    )
      return state;
    const { resolvedApproval: _resolved, shownApprovalResult: _cardEnd, heldQuestions: _held, ...rest } = state;
    return {
      ...rest,
      ...(resolved ? { resolvedApproval: resolved } : {}),
      ...(cardEnd ? { shownApprovalResult: cardEnd } : {}),
      ...(held.length ? { heldQuestions: held } : {}),
    };
  }

  changed(): string[] {
    const threads = [...this.dirty];
    this.dirty.clear();
    return threads;
  }

  forget(threadId: string): void {
    for (const [key, asked] of this.asked) if (asked.thread === threadId) this.remove(key, asked);
    this.resolved.delete(threadId);
    this.cardEnds.delete(threadId);
    this.shownOn.delete(threadId);
    this.dirty.delete(threadId);
  }

  /** The question `request` asks, kept from now on; another request on the same call replaces the one before. */
  private ask(request: ServerRequest): Asked | undefined {
    if (request.method !== 'item/tool/requestUserInput') return undefined;
    const p = asObj(request.params);
    const card = approvalCard(request);
    const callId = String(card.toolCallId ?? p.itemId ?? '');
    if (typeof p.threadId !== 'string' || !callId) return undefined;
    const key = `${p.threadId}\n${callId}`;
    const id = requestKey(request.id);
    const known = this.asked.get(key);
    if (known?.request === id) return known;
    if (known) this.drop(key, known);
    const questions = asObj(card.args).questions;
    const asked: Asked = {
      request: id,
      thread: p.threadId,
      surface: approvalSurface(request),
      callId,
      card: cardIdOf(request),
      questions: Array.isArray(questions) ? questions.map(asObj) : [],
      held: false,
    };
    this.asked.set(key, asked);
    this.requests.set(id, key);
    return asked;
  }

  private end(asked: Asked, end: HeldQuestion): void {
    if (asked.end && !(asked.end.unknown && !end.unknown)) return;
    asked.end = end;
    this.dirty.add(asked.thread);
  }

  /** Replaced by another request on the same call: its thread's next showing leaves the end out. */
  private drop(key: string, asked: Asked): void {
    this.remove(key, asked);
    if (asked.end) this.dirty.add(asked.thread);
  }

  private remove(key: string, asked: Asked): void {
    this.asked.delete(key);
    this.requests.delete(asked.request);
  }

  private heldOn(threadId: string): readonly HeldQuestion[] {
    const held: HeldQuestion[] = [];
    for (const asked of this.asked.values()) if (asked.thread === threadId && asked.end) held.push(asked.end);
    const last = this.shownOn.get(threadId) ?? NO_HELD;
    if (held.length === last.length && held.every((end, at) => end === last[at])) return last;
    const next = held.length ? held : NO_HELD;
    this.shownOn.set(threadId, next);
    return next;
  }
}

/** The transcript with each question of `held` answered as its record will show it: the call's row, or its member of a
 *  roll-up, carrying the result the record will carry. The same array for the same transcript and questions. */
const heldTranscripts = new WeakMap<readonly Obj[], { held: readonly HeldQuestion[]; rows: Obj[] }>();
function withHeldQuestions(rows: Obj[], held: readonly HeldQuestion[] | undefined): Obj[] {
  if (!held?.length) return rows;
  const made = heldTranscripts.get(rows);
  if (made?.held === held) return made.rows;
  let shown = rows;
  for (const [at, row] of rows.entries()) {
    const answered = answeredRow(row, held);
    if (answered === row) continue;
    if (shown === rows) shown = rows.slice();
    shown[at] = answered;
  }
  heldTranscripts.set(rows, { held, rows: shown });
  return shown;
}

const waitingCall = (row: Obj): boolean => typeof (row.result ?? row.rawResult) !== 'string';
const heldFor = (held: readonly HeldQuestion[], callId: unknown): HeldQuestion | undefined =>
  held.find((end) => end.callId === callId);
const unknownMark = (end: HeldQuestion): Obj => (end.unknown ? { answerUnknown: true } : {});
/** A copy of a card standing where the card does. */
const standing = (card: Obj, copy: Obj): Obj =>
  setHistoryPositions(copy, historyPositionOf(card, 'before'), historyPositionOf(card, 'after'));

function answeredRow(row: Obj, held: readonly HeldQuestion[]): Obj {
  if (row.kind !== 'tool') return row;
  if (row.aggregate !== true) {
    const end = waitingCall(row) ? heldFor(held, row.callId) : undefined;
    return end
      ? standing(row, { ...row, result: end.result, completedCount: row.count ?? 1, ...unknownMark(end) })
      : row;
  }
  if (!Array.isArray(row.toolMembers)) return row;
  let answered = 0;
  const members = row.toolMembers.map((member) => {
    const call = asObj(member);
    const end = waitingCall(call) ? heldFor(held, call.callId ?? call.id) : undefined;
    if (!end) return member;
    answered += 1;
    return {
      ...call,
      result: end.result,
      rawResult: end.result,
      completedCount: 1,
      headerFinalized: true,
      ...unknownMark(end),
    };
  });
  if (!answered) return row;
  return standing(row, { ...row, toolMembers: members, completedCount: Number(row.completedCount ?? 0) + answered });
}

/** The live row as `streamingTail` (what the terminal shows, gated to completed lines) and `streamingPartial` (the unfinished
 * line beyond it), as the engine publishes them today (turn-stream.mjs `partialNow`). */
function liveFields(live: Live): Obj {
  const { lines, rest } = live;
  const out: Obj = {};
  if (lines) {
    out.streamingTail = { ...live.identity, text: lines };
    if (rest) out.streamingPartial = { id: live.id, from: lines.length, text: rest };
  } else if (showsPartial(live)) {
    out.streamingPartial = { id: live.id, from: 0, text: rest, tail: live.identity };
  }
  return out;
}

/** The card of a server request, shaped like today's `toolApproval`: the request's own content plus its id. */
function approvalCard(r: ServerRequest): Obj {
  // The core's copy of Node's card (`normalizeToolApprovalRequest` of the hook request), with the row-shaped id the card shows
  // (room_approval.rs `card_id`; `approvalRequestOf` finds the request back from it).
  const card = asObj(r.params).card;
  if (card && typeof card === 'object' && !Array.isArray(card)) return { ...(card as Obj) };
  const {
    threadId: _t,
    turnId: _u,
    itemId: _i,
    surfaceThreadId: _s,
    chain: _c,
    requestedAt: _r,
    expiresAt: _e,
    order: _o,
    request,
    kind: _k,
    ...rest
  } = asObj(r.params);
  // An `ask_user` question carries no kind on the wire (its method says it); Node's card said `kind: 'question'` (the push notifier
  // and the card's Allow rules tell a question from an approval by it).
  return {
    ...rest,
    ...asObj(request),
    ...(r.method === 'item/tool/requestUserInput' ? { kind: 'question' } : {}),
    id: String(r.id),
  };
}

/** The thread whose approval card a server request belongs to. */
export const approvalSurface = (r: ServerRequest): string => {
  const p = r.params as unknown as { surfaceThreadId?: string; threadId: string };
  return p.surfaceThreadId ?? p.threadId;
};

/**
 * The `DesktopSessionState` of one thread. Pure: a caller that renders often memoizes on the identity of `fold`, `requests` and
 * `hostShellJobs`.
 *  - `toolApproval` is the pending request with the lowest `order` on this surface, `toolApprovalsWaiting` the others (§8.5).
 *    Both start from the engine's initial state (`null`, 0: initial-state.mjs); the counter is the queue length
 *    (tool-approval.mjs `presentNextToolApproval`) whether or not a `toolApprovalResult` is shown.
 */
export function desktopSessionState(
  fold: SessionFold,
  requests: readonly ServerRequest[],
  hostShellJobs?: Json
): DesktopSessionState {
  // Idle values of the TUI store's state (`createInitialSessionState`, context-state.mjs `baseRouteState`): the core keeps the whole log,
  // so the transcript window never spills or pages (decisions.md, the `transcriptArchive` row).
  const out: Obj = {
    sessionProvider: null,
    sessionModel: null,
    promptRestore: null,
    pendingUndo: null,
    workspace: null,
    goal: null,
    quotaResume: null,
    todo: null,
    agentScope: null,
    ...fold.fields,
    sessionId: fold.sessionId,
    items: withHeldQuestions(transcriptOf(fold.items, drawnFollows(fold.live)), fold.heldQuestions),
    structureRevision: fold.structureRevision,
    streamingTail: null,
    ...(fold.partialShown ? { streamingPartial: null } : {}),
    promptHistoryList: [],
    transcriptViewItems: null,
    transcriptViews: [],
    transcriptViewRevision: 0,
    transcriptHistoryBefore: false,
    transcriptHistoryAfter: false,
    transcriptArchive: null,
    lastTurn: null,
    themeEpoch: 0,
    // Host fields Node's session state always carries (session-host-publication.ts:281-288, session-host.ts:485-495).
    remoteEnabled: false,
    remoteSessionId: null,
    shellJobs: emptyShellJobs(),
    hostShellJobs: emptyShellJobs(),
    ...fold.fields,
    toolApproval: null,
    toolApprovalsWaiting: 0,
  };
  // The window, stated: what the core holds above it, the core item it begins at, and its generation. `transcriptHasOlder`
  // is the same fact for readers that predate `transcriptHistory`, present only when true as it always was.
  if (fold.history !== undefined) out.transcriptHistory = fold.history;
  if (fold.history === 'older') out.transcriptHasOlder = true;
  if (fold.generation !== undefined) out.transcriptGeneration = fold.generation;
  if (fold.clears !== undefined) out.transcriptClears = fold.clears;
  const windowStart = fold.coreItems?.[0];
  if (windowStart !== undefined) out.transcriptWindowStart = windowStart;
  if (fold.held) {
    Object.assign(out, positionedFields(fold, fold.held));
    if (out.transcriptHistory === 'older') out.transcriptHasOlder = true;
    else delete out.transcriptHasOlder;
  }
  if (fold.items.length) out.transcriptSpilled = { epoch: 0, rows: 0 };
  if (hostShellJobs !== undefined) out.hostShellJobs = hostShellJobs;
  if (fold.live) Object.assign(out, liveFields(fold.live));
  if (fold.thought?.said) {
    const { id, text, turnId } = fold.thought;
    out.streamingThought = { kind: 'thought', id, text, streaming: true, ...(turnId ? { turnId } : {}) };
  }
  const approval = nextApproval(requests, fold.sessionId);
  if (approval) {
    out.toolApproval = approval.card;
    out.toolApprovalsWaiting = approval.waiting;
  }
  if (fold.resolvedApproval) out.toolApprovalResult = fold.resolvedApproval;
  if (fold.shownApprovalResult) out.shownApprovalResult = fold.shownApprovalResult;
  return withRoomView(out);
}

/** What a positioned fold states of its window: `transcriptHistory` of the tail's run (whether it continues toward older
 *  rows), where it begins, and the run the reader is shown apart from it (`transcriptViewItems`, with whether it continues
 *  either way: `transcriptHistoryBefore`, `transcriptHistoryAfter`). */
function positionedFields(fold: SessionFold, held: HeldWindow): Obj {
  const tail = tailRun(held);
  const loose = fold.loose ?? NO_ROWS;
  const views = viewRuns(held);
  const view = views.at(-1);
  const history = tail ? (tail.older === null ? 'held' : 'older') : (fold.history ?? 'held');
  const byFirst = fold.views;
  const shown = views.map((run) => withHeldQuestions(viewRowsOf(held, run, loose, byFirst), fold.heldQuestions));
  // The rows of a stretch are kept while it is shown: one that joined the tail, or that its reader left, is let go
  // here with the records it was made from.
  if (byFirst) {
    const firsts = new Set(views.map((run) => held.units.get(run.positions[0] ?? '')));
    for (const unit of [...byFirst.keys()]) if (!firsts.has(unit)) byFirst.delete(unit);
  }
  return {
    transcriptPositioned: true,
    transcriptWindowVersion: held.version,
    transcriptHistory: history,
    ...(tail ? { transcriptWindowStart: tail.positions[0]! } : {}),
    // The stored records the window holds, whatever rows they draw (a tail of waits draws none).
    transcriptHeldRecords: held.units.size,
    transcriptViewItems: view ? shown.at(-1)! : null,
    transcriptHistoryBefore: view ? view.older !== null : false,
    transcriptHistoryAfter: view ? view.newer !== null : false,
    // Every stretch held apart from the tail, the one asked for last being last: readers of one window may each be
    // shown one.
    transcriptViews: views.map((run, at) => ({
      items: shown[at]!,
      before: run.older !== null,
      after: run.newer !== null,
    })),
  };
}

function nextApproval(requests: readonly ServerRequest[], sessionId: string): { card: Obj; waiting: number } | null {
  const pending = requests
    .filter((r) => r.method !== BROWSER_APPROVAL_METHOD && approvalSurface(r) === sessionId)
    .map((r, arrival) => ({ r, arrival, order: (r.params as { order: number }).order }))
    .sort((a, b) => a.order - b.order || a.arrival - b.arrival);
  const first = pending[0];
  return first ? { card: approvalCard(first.r), waiting: pending.length - 1 } : null;
}

/** A room log's `roomView` laid over its state as Node's `decorateRoomSnapshot` decorates the room's session state
 *  (`agent-room-views.ts`): busy while the room has an exchange state, the speaking member's `toolApproval`, the handed-off
 *  questions, and the typing row after the transcript. `roomView` itself is not a `DesktopSessionState` field. */
function withRoomView(out: Obj): Obj {
  const view = out.roomView;
  delete out.roomView;
  if (!view || typeof view !== 'object' || Array.isArray(view)) return out;
  const room = view as Obj;
  if (Array.isArray(room.handoffQuestions) && room.handoffQuestions.length)
    out.handoffQuestions = room.handoffQuestions;
  if (room.busy !== true) return out;
  out.busy = true;
  if (room.toolApproval && typeof room.toolApproval === 'object') out.toolApproval = room.toolApproval;
  const items = Array.isArray(out.items) ? (out.items as Json[]) : [];
  if (room.typing && typeof room.typing === 'object') out.items = [...items, room.typing];
  return out;
}

/** `desktopSessionState` of a folded thread of `client`; `undefined` when the thread is not subscribed. */
export function sessionStateOf(client: ProtocolClient<SessionFold>, threadId: string): DesktopSessionState | undefined {
  const fold = client.store.thread(threadId);
  if (!fold) return undefined;
  return desktopSessionState(fold.state, client.pendingServerRequests(), client.store.section('hostShellJobs')?.value);
}

/** The thread's states as Node's frame publisher published them (frame-batched-store.mjs): `listener` hears the first fold of the
 *  thread and then one state per `thread/frame`, its `structureRevision` the frames' (one up per frame that changed the rows'
 *  structure). A fold that replaces the thread's (a resume's new snapshot: another window, a redial) is a first fold again, its
 *  frames counted from none.
 *
 *  What is heard is kept per fold, by the fold's `origin` (`initialSteps`: one new object per snapshot, carried unchanged by every
 *  incremental step of the reducer), so it goes with the fold: a thread that is unsubscribed or lost leaves nothing behind. A
 *  fold without an `origin` is heard at every change. The phone shows these; a reader of every change uses `sessionStateOf`.
 *
 *  Each state is heard with the feed position it was folded up to. A note that schedules no frame and leaves the fold as it was
 *  (stage, model-request and tool-batch telemetry) makes the state last heard current at its later position: `current` hears
 *  that position, with the state last heard, so a reader comparing with a received position (`feedPosition`) always reaches it. */
export function subscribeFramedSessionStates(
  client: ProtocolClient<SessionFold>,
  threadId: () => string | undefined,
  listener: (threadId: string, state: DesktopSessionState, position: StreamPosition) => void,
  current?: (threadId: string, state: DesktopSessionState, position: StreamPosition) => void
): () => void {
  const heard = new WeakMap<
    object,
    { frames: number; fold: SessionFold; state: DesktopSessionState; position: StreamPosition }
  >();
  return client.store.subscribe((change) => {
    if (change.type !== 'thread') return;
    const id = threadId() ?? change.threadId;
    if (change.threadId !== id) return;
    const entry = client.store.thread(id);
    const fold = entry?.state;
    if (!entry || !fold) return;
    const frames = fold.frames ?? 0;
    const position: StreamPosition = { epoch: entry.feed.epoch, seq: entry.feed.seq, order: entry.order };
    const last = fold.origin ? heard.get(fold.origin) : undefined;
    if (last && last.frames === frames) {
      if (current && last.fold === fold && !streamPositionReached(last.position, position)) {
        heard.set(fold.origin as object, { ...last, position });
        current(id, last.state, position);
      }
      return;
    }
    const state = {
      ...desktopSessionState(fold, client.pendingServerRequests(), client.store.section('hostShellJobs')?.value),
      structureRevision: fold.framedRevision ?? fold.structureRevision,
    };
    if (fold.origin) heard.set(fold.origin, { frames, fold, state, position });
    listener(id, state, position);
  });
}
