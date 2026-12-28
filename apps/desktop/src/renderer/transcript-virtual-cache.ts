import { getChatTextScale } from './chat-text-size-preference';
import { registerIdleReclaim } from './idle-reclaim';
import { enforceRendererCacheBudget, registerBudgetedCache } from './renderer-cache-budget';

export interface TranscriptVirtualMeasurement {
  readonly key: string | number | bigint;
  readonly index: number;
  readonly start: number;
  readonly end: number;
  readonly size: number;
}

export const TRANSCRIPT_ROW_ESTIMATE = 60;
// Rows per side mounted past the view before the viewport is measured, and what a first paint prepares
// (session-open-intent.ts). A measured list mounts a viewport height per side instead.
export const TRANSCRIPT_VIRTUAL_OVERSCAN = 10;
/** The shortest row the list paints: the live band's line (desktop/12-transcript.css). */
export const TRANSCRIPT_MIN_ROW_PX = 24;
/** Deterministic initial row height priors for coding transcripts (12-transcript.css / 14-live-activity.css). */
export const TRANSCRIPT_THINKING_ROW_PX = 24;
export const TRANSCRIPT_LIVE_ASSISTANT_ROW_PX = 24;
export const TRANSCRIPT_COLLAPSED_TOOL_ROW_PX = 24;
/** The step of a part under what is over it. */
export const TRANSCRIPT_PART_STEP_PX = 12;
/** The lead of a band, and of the end line that takes its place, under what is over it. */
export const TRANSCRIPT_BAND_STEP_PX = 16;
/** The step of the line of a turn's work, and of the text it stands over: the line goes with that text. */
export const TRANSCRIPT_LINE_STEP_PX = 20;
export const TRANSCRIPT_UNDER_LINE_STEP_PX = 4;
/** The step of a part within the work opened under a turn's line, and the room the last of it keeps over the text. */
export const TRANSCRIPT_INSIDE_STEP_PX = 8;
export const TRANSCRIPT_OPENED_FOOT_PX = 8;
export const TRANSCRIPT_AFTER_CHANGES_STEP_PX = 20;
export const TRANSCRIPT_DIVIDER_STEP_PX = 24;
// Breathing room above the measured composer footprint. The footprint itself
// is supplied by the dock, never guessed from an expected number of controls.
export const TRANSCRIPT_BOTTOM_SPACER = 24;
const TRANSCRIPT_VIRTUAL_CACHE_LIMIT = 16;
const WIDTH_BUCKETS_PER_SESSION = 3;
/** Rows whose sizes are remembered over all sessions and widths: some twenty long conversations, about 3 MB. The least
 *  recently left go first; of one longer than that alone, its last rows stay, where it is opened. */
const TRANSCRIPT_VIRTUAL_ROWS_LIMIT = 20_000;
/** What a remembered row is counted as in the cache budget, beside its key: five fields of an object. */
const ROW_CHARS = 32;
const WIDTH_MATCH_TOLERANCE_PX = 2;
/** Set on the viewport while the list owes a re-estimate of its unmeasured
 *  rows (transcript-list-estimates.ts): its geometry is not final yet. */
export const TRANSCRIPT_RELEARN_ATTRIBUTE = 'data-transcript-relearn';
/** Set on the virtual list space (`pending` | `ready`): whether the committed window and visible in-flow rows
 *  are laid out and measured for entry reveal without waiting on offscreen overscan. */
export const TRANSCRIPT_ENTRY_LAYOUT_ATTRIBUTE = 'data-entry-layout';

export interface TranscriptVirtualSnapshot {
  measurements?: TranscriptVirtualMeasurement[];
  /** Quantized viewport width (px) at which these measurements were taken (0 = unknown/legacy). */
  width?: number;
}

interface SessionWidthBuckets {
  scale: number;
  /** Most recently used width bucket last. */
  buckets: { width: number; measurements: TranscriptVirtualMeasurement[]; chars: number }[];
}

const snapshots = new Map<string, SessionWidthBuckets>();
let snapshotRows = 0;
let snapshotChars = 0;

const measurementChars = (measurements: readonly TranscriptVirtualMeasurement[]): number =>
  measurements.reduce((sum, { key }) => sum + ROW_CHARS + (typeof key === 'string' ? key.length : 0), 0);

function countSnapshots(): void {
  snapshotRows = 0;
  snapshotChars = 0;
  for (const { buckets } of snapshots.values()) {
    for (const { measurements, chars } of buckets) {
      snapshotRows += measurements.length;
      snapshotChars += chars;
    }
  }
}

/** Drops the least recently used widths, oldest session first, while `over` says so. */
function trimSnapshots(over: () => boolean): void {
  for (const [sessionKey, entry] of [...snapshots]) {
    while (over() && entry.buckets.length > 0) {
      entry.buckets = entry.buckets.slice(1);
      if (entry.buckets.length === 0) snapshots.delete(sessionKey);
      countSnapshots();
    }
  }
}

registerBudgetedCache({
  name: 'transcript-row-sizes',
  chars: () => snapshotChars,
  trim: (target) => trimSnapshots(() => snapshotChars > target),
});
// A mounted list has its own sizes, and the reader's place is a row (transcript-list-reader-place.ts): a list opened
// without these measures its rows as a conversation opened for the first time does.
registerIdleReclaim(() => {
  snapshots.clear();
  countSnapshots();
});
// A materialized draft keeps the row-key namespace it painted with.
const namespaces = new Map<string, string>();
let draftNamespaces = 0;

export function nextDraftTranscriptNamespace(): string {
  draftNamespaces += 1;
  return `draft-${draftNamespaces}`;
}

/** The namespace a session's rows are keyed with — its own, unless it was
 *  promoted from a draft whose namespace its cached geometry still uses. */
export function transcriptRowNamespace(sessionKey: string): string {
  return namespaces.get(sessionKey) || sessionKey;
}

function touchRecent<V>(map: Map<string, V>, key: string, value: V): void {
  map.delete(key);
  map.set(key, value);
  while (map.size > TRANSCRIPT_VIRTUAL_CACHE_LIMIT) {
    const oldest = map.keys().next().value;
    if (oldest === undefined) break;
    map.delete(oldest);
  }
}

export function rememberTranscriptRowNamespace(sessionKey: string, namespace: string): void {
  if (!sessionKey || !namespace || sessionKey === namespace) return;
  touchRecent(namespaces, sessionKey, namespace);
}

function quantizeWidth(width: number | undefined): number {
  return typeof width === 'number' && Number.isFinite(width) && width > 0 ? Math.round(width) : 0;
}

/** The sizes remembered of the session's rows, while they match the active chat
 *  text scale and (when provided) the current pane width within 2px. Stale-width
 *  measurements from another split or side-dock state are never replayed as measured. */
export function readTranscriptVirtualSnapshot(
  sessionKey: string,
  width?: number
): TranscriptVirtualSnapshot | undefined {
  if (!sessionKey) return undefined;
  const entry = snapshots.get(sessionKey);
  if (!entry || entry.scale !== getChatTextScale() || entry.buckets.length === 0) return undefined;
  const target = quantizeWidth(width);
  const bucket =
    target === 0
      ? entry.buckets.at(-1)
      : entry.buckets.findLast(({ width }) => width > 0 && Math.abs(width - target) <= WIDTH_MATCH_TOLERANCE_PX);
  return bucket ? { measurements: bucket.measurements, width: bucket.width } : undefined;
}

/** Final geometry handed over when the session leaves the screen. */
export function rememberTranscriptVirtualMeasurements(
  sessionKey: string,
  measurements: TranscriptVirtualMeasurement[],
  width?: number
): void {
  if (!sessionKey || measurements.length === 0) return;
  const scale = getChatTextScale();
  const qWidth = quantizeWidth(width);
  const existing = snapshots.get(sessionKey);
  const buckets = existing && existing.scale === scale ? existing.buckets.slice() : [];
  const matchIndex = buckets.findIndex((bucket) =>
    qWidth === 0 ? bucket.width === 0 : Math.abs(bucket.width - qWidth) <= WIDTH_MATCH_TOLERANCE_PX
  );
  if (matchIndex >= 0) buckets.splice(matchIndex, 1);
  const kept =
    measurements.length > TRANSCRIPT_VIRTUAL_ROWS_LIMIT
      ? measurements.slice(-TRANSCRIPT_VIRTUAL_ROWS_LIMIT)
      : measurements;
  buckets.push({ width: qWidth, measurements: kept, chars: measurementChars(kept) });
  while (buckets.length > WIDTH_BUCKETS_PER_SESSION) buckets.shift();
  touchRecent(snapshots, sessionKey, { scale, buckets });
  countSnapshots();
  trimSnapshots(() => snapshotRows > TRANSCRIPT_VIRTUAL_ROWS_LIMIT);
  enforceRendererCacheBudget();
}

/** Lets go of everything remembered of the session's list. */
export function forgetTranscriptVirtualSnapshot(sessionKey: string): void {
  snapshots.delete(sessionKey);
  countSnapshots();
}

/** The rows whose sizes are remembered, over every session: what the cache holds. */
export function transcriptVirtualCacheStats(): { sessions: number; rows: number } {
  return { sessions: snapshots.size, rows: snapshotRows };
}
