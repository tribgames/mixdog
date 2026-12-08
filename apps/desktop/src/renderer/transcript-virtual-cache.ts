import { getChatTextScale } from './chat-text-size-preference';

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
export const TRANSCRIPT_BAND_LEAD_PX = 16;
export const TRANSCRIPT_LIVE_ASSISTANT_ROW_PX = 24;
export const TRANSCRIPT_COLLAPSED_TOOL_ROW_PX = 30;
export const TRANSCRIPT_PART_STEP_PX = 8;
export const TRANSCRIPT_AFTER_CHANGES_STEP_PX = 20;
export const TRANSCRIPT_DIVIDER_STEP_PX = 24;
// Breathing room above the measured composer footprint. The footprint itself
// is supplied by the dock, never guessed from an expected number of controls.
export const TRANSCRIPT_BOTTOM_SPACER = 24;
const TRANSCRIPT_VIRTUAL_CACHE_LIMIT = 16;
const WIDTH_BUCKETS_PER_SESSION = 3;
const WIDTH_MATCH_TOLERANCE_PX = 2;
/** Set on the viewport while the list owes a re-estimate of its unmeasured
 *  rows (transcript-list-estimates.ts): its geometry is not final yet. */
export const TRANSCRIPT_RELEARN_ATTRIBUTE = 'data-transcript-relearn';

export interface TranscriptVirtualSnapshot {
  measurements?: TranscriptVirtualMeasurement[];
  /** Quantized viewport width (px) at which these measurements were taken (0 = unknown/legacy). */
  width?: number;
}

interface SessionWidthBuckets {
  scale: number;
  /** Most recently used width bucket last. */
  buckets: { width: number; measurements: TranscriptVirtualMeasurement[] }[];
}

const snapshots = new Map<string, SessionWidthBuckets>();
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

export function rememberTranscriptRowNamespace(sessionKey: string, namespace: string): void {
  if (!sessionKey || !namespace || sessionKey === namespace) return;
  namespaces.delete(sessionKey);
  namespaces.set(sessionKey, namespace);
  while (namespaces.size > TRANSCRIPT_VIRTUAL_CACHE_LIMIT) {
    const oldest = namespaces.keys().next().value;
    if (oldest === undefined) break;
    namespaces.delete(oldest);
  }
}

function quantizeWidth(width: number | undefined): number {
  return typeof width === 'number' && Number.isFinite(width) && width > 0 ? Math.round(width) : 0;
}

function touchSession(sessionKey: string, entry: SessionWidthBuckets): void {
  snapshots.delete(sessionKey);
  snapshots.set(sessionKey, entry);
  while (snapshots.size > TRANSCRIPT_VIRTUAL_CACHE_LIMIT) {
    const oldest = snapshots.keys().next().value;
    if (oldest === undefined) break;
    snapshots.delete(oldest);
  }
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
  if (target === 0) {
    const latest = entry.buckets[entry.buckets.length - 1];
    return latest ? { measurements: latest.measurements, width: latest.width } : undefined;
  }
  for (let i = entry.buckets.length - 1; i >= 0; i -= 1) {
    const bucket = entry.buckets[i]!;
    if (bucket.width > 0 && Math.abs(bucket.width - target) <= WIDTH_MATCH_TOLERANCE_PX) {
      return { measurements: bucket.measurements, width: bucket.width };
    }
  }
  return undefined;
}

/** Final geometry handed over when the session leaves the screen. */
export function rememberTranscriptVirtualMeasurements(
  sessionKey: string,
  measurements: TranscriptVirtualMeasurement[],
  width?: number
): void {
  if (!sessionKey) return;
  if (measurements.length === 0) return;
  const scale = getChatTextScale();
  const qWidth = quantizeWidth(width);
  const existing = snapshots.get(sessionKey);
  const buckets = existing && existing.scale === scale ? existing.buckets.slice() : [];
  const matchIndex = buckets.findIndex((bucket) =>
    qWidth === 0 ? bucket.width === 0 : Math.abs(bucket.width - qWidth) <= WIDTH_MATCH_TOLERANCE_PX
  );
  if (matchIndex >= 0) buckets.splice(matchIndex, 1);
  buckets.push({ width: qWidth, measurements });
  while (buckets.length > WIDTH_BUCKETS_PER_SESSION) buckets.shift();
  touchSession(sessionKey, { scale, buckets });
}

/** Lets go of everything remembered of the session's list. */
export function forgetTranscriptVirtualSnapshot(sessionKey: string): void {
  snapshots.delete(sessionKey);
}

/** The rows whose sizes are remembered, over every session: what the cache holds. */
export function transcriptVirtualCacheStats(): { sessions: number; rows: number } {
  let rows = 0;
  for (const entry of snapshots.values()) {
    for (const bucket of entry.buckets) rows += bucket.measurements.length;
  }
  return { sessions: snapshots.size, rows };
}
