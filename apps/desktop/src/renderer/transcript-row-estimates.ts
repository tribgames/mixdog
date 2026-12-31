import type { RendererCacheName } from '../shared/renderer-cache';
import type { TranscriptItem } from './desktop-types';
import { messageSenderOf } from './message-sender';
import { profileCacheStorage } from './profile-cache-storage';
import { isThreadDivider } from './transcript-primitives';
import { userTranscriptDisplayText } from './transcript-row';
import { groupSteps, type TranscriptRowModel } from './transcript-rows';
import { followsWithin, isInside } from './turn-fold';
import {
  TRANSCRIPT_AFTER_CHANGES_STEP_PX,
  TRANSCRIPT_BAND_STEP_PX,
  TRANSCRIPT_COLLAPSED_TOOL_ROW_PX,
  TRANSCRIPT_DIVIDER_STEP_PX,
  TRANSCRIPT_INSIDE_STEP_PX,
  TRANSCRIPT_LINE_STEP_PX,
  TRANSCRIPT_LIVE_ASSISTANT_ROW_PX,
  TRANSCRIPT_OPENED_FOOT_PX,
  TRANSCRIPT_PART_STEP_PX,
  TRANSCRIPT_ROW_ESTIMATE,
  TRANSCRIPT_THINKING_ROW_PX,
  TRANSCRIPT_UNDER_LINE_STEP_PX,
} from './transcript-virtual-cache';

/** What paints the rows: a coding transcript, a bot's chat, or a group room
 *  (member speeches, a band that is empty between member turns). */
export type TranscriptRowSurface = 'coding' | 'agent' | 'room';

// The key is the phone's and the browser's; the desktop's heights are the main
// process's cache of that name.
const STORAGE_KEY = 'mixdog.transcript-row-heights.v2';
const PROFILE_CACHE = 'transcript-row-heights-v2' satisfies RendererCacheName;
const KEY_LIMIT = 2_000;
const SHAPE_SAMPLES = 24;
const SHAPE_LIMIT = 400;
const SHAPE_WIDTH_STEP = 32;
const SAVE_DELAY_MS = 2_000;

/** Of the stylesheet the heights were measured under: heights stored under another are let go. Raised as the steps between
 *  rows change, or what the width they are filed by is the width of (through 3 the pane's, now the rows' column's). */
const LAYOUT = 4;

interface StoredHeights {
  layout: number;
  keys: [string, number][];
  shapes: [string, number[]][];
}

function lengthBucket(text: string): number {
  // 0, 1-31, 32-63, 64-127, … : wraps grow with length, coarsely.
  return text.length === 0 ? 0 : Math.min(14, Math.floor(Math.log2(text.length)) - 3);
}

function textOf(item: TranscriptItem | undefined): string {
  return typeof item?.text === 'string' ? item.text : '';
}

/** The text a user row shows, by the item: what it travelled in (a bot's envelope, a session's) adds no height. */
const shownOfItem = new WeakMap<TranscriptItem, { text: string; shown: string }>();
function shownTextOf(item: TranscriptItem): string {
  const text = textOf(item);
  const known = shownOfItem.get(item);
  if (known?.text === text) return known.shown;
  const shown = userTranscriptDisplayText(item);
  shownOfItem.set(item, { text, shown });
  return shown;
}

/** Markdown block features that change a reply's height beyond its length. */
function markdownFeatures(text: string): string {
  const fences = (text.match(/^\s*(```|~~~)/gm)?.length ?? 0) >> 1;
  const tableRows = text.match(/^\s*\|.*\|\s*$/gm)?.length ?? 0;
  const listItems = text.match(/^\s*(?:[-*+]|\d+[.)])\s+/gm)?.length ?? 0;
  const headings = text.match(/^\s*#{1,6}\s/gm)?.length ?? 0;
  const paragraphs = text.split(/\n\s*\n/).filter((part) => part.trim()).length;
  const bucket = (count: number) => {
    if (count === 0) return 0;
    if (count < 3) return 1;
    return count < 8 ? 2 : 3;
  };
  return `${Math.min(fences, 3)}${bucket(tableRows)}${bucket(listItems)}${bucket(headings)}${bucket(paragraphs)}`;
}

/** markdownFeatures of an item's text, by the item, read again only when its text is another: a width or an estimate
 *  let go reads every reply's shape, twice. */
const featuresOfItem = new WeakMap<TranscriptItem, { text: string; features: string }>();
function itemMarkdownFeatures(item: TranscriptItem | undefined): string {
  const text = textOf(item);
  if (!item) return markdownFeatures(text);
  const known = featuresOfItem.get(item);
  if (known?.text === text) return known.features;
  const features = markdownFeatures(text);
  featuresOfItem.set(item, { text, features });
  return features;
}

/** A message another session or a bot sent carries its sender's tag: its heights are apart from the reader's own, and
 *  from those stored under `|sent`, when it was drawn another way. '' for the reader's own, whose heights stay as they
 *  were stored. */
function sentInAs(item: TranscriptItem | undefined): string {
  return messageSenderOf(item) ? '|tagged' : '';
}

/** Coarse content signature: rows with one shape render to similar heights. */
function transcriptRowShape(row: TranscriptRowModel): string {
  switch (row._tag) {
    case 'TurnGap':
    case 'BandRest':
    case 'TurnWork':
    case 'Thinking':
      return row._tag;
    case 'UserMessage': {
      const text = shownTextOf(row.item);
      const lines = Math.min(8, text.split('\n').length);
      // A steer line (waiting, sending or read) adds one fixed-height line.
      const steerLine = row.item?.steer || row.item?.steered === true || row.item?.fromQueue === true ? 1 : 0;
      // The 0 keeps the shape the one stored heights were learned under.
      return `user:${lengthBucket(text)}:${lines}:0:${steerLine}${sentInAs(row.item)}`;
    }
    case 'AssistantPart': {
      const text = textOf(row.item);
      // A room's typing bubble, quiet pass and speech are all empty-or-short
      // notices of very different heights: one shape would blend them.
      return `reply:${row.item?.kind ?? ''}${row.item?.room?.kind ? `/${row.item.room.kind}` : ''}:${lengthBucket(text)}:${itemMarkdownFeatures(row.item)}:${row.completion ? 1 : 0}:${row.turnChanges ? 1 : 0}${row.inside ? ':inside' : ''}`;
    }
    case 'ToolActivity': {
      if (row.made) return 'tool:made';
      const steps = groupSteps(row);
      const kinds = [...new Set(steps.map((item) => item?.kind ?? ''))].sort().join('+');
      return `tool:${kinds}:${steps.length > 8 ? 9 : steps.length}${row.bare || row.apart ? ':bare' : ''}${row.alone ? ':alone' : ''}`;
    }
    case 'Error':
      return `error:${row.failures.length > 1 ? 2 : 1}:${row.turnChanges ? 1 : 0}`;
  }
}

/** How a row is drawn where its key does not tell: one row stands in the open or in the work opened under a turn's line,
 *  there as its thoughts alone, or as what its calls made. '' in the open, as heights were stored before work folded. */
function drawnAs(row: TranscriptRowModel): string {
  if (row._tag === 'ToolActivity' && row.made) return '|made';
  const inside = isInside(row) ? '|inside' : '';
  if (row._tag === 'UserMessage') return `${inside}${sentInAs(row.item)}`;
  if (row._tag !== 'ToolActivity' || !row.bare) return inside;
  return `${inside}|bare${row.alone ? '|alone' : ''}`;
}

/** A row's kind: an unmeasured row of a shape not seen yet is estimated from the rows of its kind measured at that
 *  width, not from one height for every row. A message's kind keeps its length: a one-line note is not as tall as the
 *  long replies of its kind. */
function transcriptRowKind(row: TranscriptRowModel): string {
  switch (row._tag) {
    case 'UserMessage':
      return `user:${lengthBucket(shownTextOf(row.item))}${sentInAs(row.item)}`;
    case 'AssistantPart':
      return `reply:${row.item?.kind ?? ''}${row.item?.room?.kind ? `/${row.item.room.kind}` : ''}:${lengthBucket(textOf(row.item))}`;
    case 'ToolActivity':
      if (row.made) return 'tool:made';
      return `tool:${Math.min(9, groupSteps(row).length)}${row.bare || row.apart ? ':bare' : ''}${row.alone ? ':alone' : ''}`;
    case 'Error':
      return 'error';
    default:
      return row._tag;
  }
}

/** Deterministic base prior when no row/shape height is learned yet (coding surface). */
function deterministicRowBasePrior(
  row: TranscriptRowModel | undefined,
  surface: TranscriptRowSurface = 'coding'
): number | null {
  if (!row || surface !== 'coding') return null;
  if (row._tag === 'Thinking' || row._tag === 'TurnWork') return TRANSCRIPT_THINKING_ROW_PX;
  if (row._tag === 'BandRest') return TRANSCRIPT_BAND_STEP_PX;
  if (row._tag === 'AssistantPart' && row.live === true) return TRANSCRIPT_LIVE_ASSISTANT_ROW_PX;
  if (row._tag === 'ToolActivity') return TRANSCRIPT_COLLAPSED_TOOL_ROW_PX;
  return null;
}

/** Whether the live band, or what stands in its place, leads in under a row of this kind. */
export const leadsBand = (tag: TranscriptRowModel['_tag'] | undefined): boolean =>
  tag === 'AssistantPart' || tag === 'ToolActivity' || tag === 'TurnWork';
/** Whether a row of this kind is a part of its turn: the one under it takes a step. */
export const isTurnPart = (tag: TranscriptRowModel['_tag'] | undefined): boolean => leadsBand(tag) || tag === 'Error';
/** Whether `row` is a divider that splits the thread. */
export const dividesThread = (row: TranscriptRowModel | undefined): boolean =>
  row?._tag === 'AssistantPart' && isThreadDivider(row.item);

/** Whether `row` takes a turn's gap under `before` for its step: under the card of changed files that closes a turn, and
 *  between the stretches of the work opened under a turn's line. */
export function stepsWide(before: TranscriptRowModel | undefined, row: TranscriptRowModel): boolean {
  if (isInside(row)) return before?._tag !== 'TurnWork' && !followsWithin(row, before);
  return (before?._tag === 'AssistantPart' || before?._tag === 'Error') && Boolean(before.turnChanges);
}

/** Whether `row` is a text under the line of the work done with it: as near to it, open or not. */
export const textUnderLine = (before: TranscriptRowModel | undefined, row: TranscriptRowModel): boolean =>
  (before?._tag === 'TurnWork' || isInside(before)) && row._tag === 'AssistantPart' && !isInside(row);

/** Whether `row` ends the work opened under a turn's line, over the text done with it. It keeps the room between the two:
 *  that opens and shuts with the row. */
export const endsOpened = (row: TranscriptRowModel, next: TranscriptRowModel | undefined): boolean =>
  next?._tag === 'AssistantPart' &&
  next.item.kind !== 'turndone' &&
  !dividesThread(next) &&
  isInside(row) &&
  textUnderLine(row, next);

/** Deterministic initial height prior including neighbour band/step padding (coding surface). */
export function transcriptRowInitialPrior(
  rows: readonly TranscriptRowModel[],
  index: number,
  surface: TranscriptRowSurface = 'coding'
): number | null {
  const row = rows[index];
  const base = deterministicRowBasePrior(row, surface);
  if (base === null || !row) return null;
  const before = index > 0 ? rows[index - 1] : undefined;
  if (row._tag === 'BandRest')
    return before?.key === row.under ? base : TRANSCRIPT_BAND_STEP_PX + TRANSCRIPT_THINKING_ROW_PX;
  const dividedAbove = dividesThread(before);
  if (row._tag === 'TurnWork') return base + (isTurnPart(before?._tag) ? TRANSCRIPT_LINE_STEP_PX : 0);
  if (row._tag === 'Thinking' || (row._tag === 'ToolActivity' && dividedAbove))
    return base + (leadsBand(before?._tag) ? TRANSCRIPT_BAND_STEP_PX : 0);
  const stepBefore = !dividedAbove && isTurnPart(before?._tag);
  const afterChanges = stepBefore && stepsWide(before, row);
  let topPadding = 0;
  if (dividedAbove) topPadding = TRANSCRIPT_DIVIDER_STEP_PX;
  else if (afterChanges) topPadding = TRANSCRIPT_AFTER_CHANGES_STEP_PX;
  else if (textUnderLine(before, row)) topPadding = TRANSCRIPT_UNDER_LINE_STEP_PX;
  else if (stepBefore) topPadding = isInside(row) ? TRANSCRIPT_INSIDE_STEP_PX : TRANSCRIPT_PART_STEP_PX;
  return base + topPadding + (endsOpened(row, rows[index + 1]) ? TRANSCRIPT_OPENED_FOOT_PX : 0);
}

/** Keys derived from an item id survive reloads; positional keys do not. */
function persistentKey(row: TranscriptRowModel): boolean {
  if (row._tag === 'UserMessage' || row._tag === 'AssistantPart')
    return row.item?.id !== undefined && row.item?.id !== null;
  if (row._tag === 'ToolActivity') return groupSteps(row).some((item) => item?.id !== undefined && item?.id !== null);
  return row._tag === 'TurnGap';
}

function median(samples: readonly number[]): number {
  const sorted = [...samples].sort((a, b) => a - b);
  return sorted[sorted.length >> 1] ?? TRANSCRIPT_ROW_ESTIMATE;
}

/** Every call takes an optional `variant`: what the row paints in its current
 *  context beyond its own content (an agent chat's tool round: how many lines
 *  it draws, transcript-list-estimates.ts). Rows learn and are remembered per
 *  variant, so a row whose variant changed is not estimated from its old height. */
export interface TranscriptRowHeightStore {
  /** Best known height for an unmeasured row at this width: its own, its shape's, then its kind's. */
  estimate(
    row: TranscriptRowModel | undefined,
    width: number,
    surface?: TranscriptRowSurface,
    variant?: string
  ): number;
  /** Whether `estimate` would return the row's or its shape's learned height, not a fallback. */
  knows(row: TranscriptRowModel | undefined, width: number, surface?: TranscriptRowSurface, variant?: string): boolean;
  /** Whether this very row was measured at this width: what it painted then, extras under it included. */
  remembers(row: TranscriptRowModel, width: number, surface?: TranscriptRowSurface, variant?: string): boolean;
  /** A settled measured height of `row` at this width (0 for a row that paints
   *  nothing). True when it taught a shape something new (a first sample or a
   *  moved median). */
  record(
    row: TranscriptRowModel,
    width: number,
    size: number,
    surface?: TranscriptRowSurface,
    variant?: string
  ): boolean;
}

export function createTranscriptRowHeightStore(
  storage?: Pick<Storage, 'getItem' | 'setItem'> | null
): TranscriptRowHeightStore {
  const keys = new Map<string, number>();
  const shapes = new Map<string, number[]>();
  const medians = new Map<string, number>();
  const sampled = new Set<string>();
  let saveTimer: ReturnType<typeof setTimeout> | null = null;
  try {
    const raw = storage?.getItem(STORAGE_KEY);
    const read = raw ? (JSON.parse(raw) as Partial<StoredHeights>) : null;
    const stored = read?.layout === LAYOUT ? read : null;
    for (const [key, size] of stored?.keys ?? []) if (typeof key === 'string' && size >= 0) keys.set(key, size);
    for (const [shape, samples] of stored?.shapes ?? []) {
      if (typeof shape !== 'string' || !Array.isArray(samples) || samples.length === 0) continue;
      shapes.set(shape, samples.slice(-SHAPE_SAMPLES));
      medians.set(shape, median(samples));
    }
  } catch {
    /* unreadable store: start empty */
  }
  const save = () => {
    saveTimer = null;
    try {
      storage?.setItem(
        STORAGE_KEY,
        JSON.stringify({ layout: LAYOUT, keys: [...keys], shapes: [...shapes] } satisfies StoredHeights)
      );
    } catch {
      /* quota or private mode: estimates stay in memory */
    }
  };
  const scheduleSave = () => {
    if (!storage || saveTimer) return;
    saveTimer = setTimeout(save, SAVE_DELAY_MS);
  };
  // Coding keys carry no surface: the heights stored before surfaces existed
  // were all learned there.
  const surfaceOf = (surface: TranscriptRowSurface) => (surface === 'coding' ? '' : `${surface}|`);
  // No variant leaves the key as it was stored before variants existed.
  const variantOf = (variant = '') => (variant ? `|${variant}` : '');
  const keyAt = (row: TranscriptRowModel, width: number, surface: TranscriptRowSurface = 'coding', variant?: string) =>
    `${surfaceOf(surface)}${Math.round(width)}|${row.key}${drawnAs(row)}${variantOf(variant)}`;
  const bucketAt = (width: number, surface: TranscriptRowSurface = 'coding') =>
    `${surfaceOf(surface)}${Math.round(width / SHAPE_WIDTH_STEP) * SHAPE_WIDTH_STEP}`;
  const shapeAt = (row: TranscriptRowModel, width: number, surface?: TranscriptRowSurface, variant?: string) =>
    `${bucketAt(width, surface)}|${transcriptRowShape(row)}${variantOf(variant)}`;
  // Kinds are learned beside the shapes, under a prefix no shape takes.
  const kindAt = (row: TranscriptRowModel, width: number, surface?: TranscriptRowSurface, variant?: string) =>
    `${bucketAt(width, surface)}|kind=${transcriptRowKind(row)}${variantOf(variant)}`;
  /** Adds a sample to a shape or kind; true when its median moved. */
  const sample = (shape: string, size: number) => {
    const before = medians.get(shape);
    const samples = shapes.get(shape) ?? [];
    samples.push(size);
    if (samples.length > SHAPE_SAMPLES) samples.splice(0, samples.length - SHAPE_SAMPLES);
    shapes.delete(shape);
    shapes.set(shape, samples);
    medians.set(shape, median(samples));
    while (shapes.size > SHAPE_LIMIT) {
      const oldest = shapes.keys().next().value;
      if (oldest === undefined) break;
      shapes.delete(oldest);
      medians.delete(oldest);
    }
    return medians.get(shape) !== before;
  };
  return {
    estimate(row, width, surface, variant) {
      if (!row || !(width > 0)) return deterministicRowBasePrior(row, surface) ?? TRANSCRIPT_ROW_ESTIMATE;
      const known = keys.get(keyAt(row, width, surface, variant));
      if (known !== undefined) return known;
      return (
        medians.get(shapeAt(row, width, surface, variant)) ??
        medians.get(kindAt(row, width, surface, variant)) ??
        deterministicRowBasePrior(row, surface) ??
        TRANSCRIPT_ROW_ESTIMATE
      );
    },
    knows(row, width, surface, variant) {
      if (!row || !(width > 0)) return false;
      return keys.has(keyAt(row, width, surface, variant)) || medians.has(shapeAt(row, width, surface, variant));
    },
    remembers(row, width, surface, variant) {
      return width > 0 && keys.has(keyAt(row, width, surface, variant));
    },
    record(row, width, size, surface, variant) {
      if (!(width > 0) || !(size >= 0)) return false;
      const rounded = Math.round(size);
      const key = keyAt(row, width, surface, variant);
      if (persistentKey(row) && keys.get(key) !== rounded) {
        keys.delete(key);
        keys.set(key, rounded);
        while (keys.size > KEY_LIMIT) {
          const oldest = keys.keys().next().value;
          if (oldest === undefined) break;
          keys.delete(oldest);
        }
        scheduleSave();
      }
      // One sample per row: a row re-measured on every streamed chunk or
      // toggle must not outvote the rest of its shape.
      if (sampled.has(key)) return false;
      if (sampled.size >= KEY_LIMIT * 4) sampled.clear();
      sampled.add(key);
      sample(kindAt(row, width, surface, variant), rounded);
      const moved = sample(shapeAt(row, width, surface, variant), rounded);
      scheduleSave();
      return moved;
    },
  };
}

let sharedStore: TranscriptRowHeightStore | null = null;

/** The app-wide store, persisted in the desktop's profile file, or in localStorage on the phone and browser surfaces. */
export function transcriptRowHeightStore(): TranscriptRowHeightStore {
  if (!sharedStore) {
    let storage: Pick<Storage, 'getItem' | 'setItem'> | null = profileCacheStorage(PROFILE_CACHE);
    try {
      storage ??= typeof window !== 'undefined' ? window.localStorage : null;
    } catch {
      storage = null;
    }
    sharedStore = createTranscriptRowHeightStore(storage);
  }
  return sharedStore;
}
