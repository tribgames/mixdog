import {
  reportTranscriptRead,
  type TranscriptReadDiagnostic,
  type TranscriptReadDetails,
} from '../shared/transcript-read-diagnostics';

// Only pending reads are observed. Streaming tokens do not generate records.
const reads = new Map<
  string,
  {
    traceId: string;
    startedAt: number;
    received: boolean;
    applied: boolean;
    settled: boolean;
    reported: Set<string>;
  }
>();
const MAX_READ_TRACES = 64;

/** A transcript read's record, kept in the desktop diagnostics file. */
export function emitReadDiagnostic(diagnostic: TranscriptReadDiagnostic): void {
  window.mixdogDesktop?.rendererDiagnostic?.(diagnostic);
}

type Stage = TranscriptReadDiagnostic['stage'];
interface Entry {
  visit: number;
  traceId: string;
  startedAt: number;
  reported: Map<Stage, number | undefined>;
}

// One subscription may serve several panes. A visit ends independently of its subscription and of any explicit read.
const entries = new Map<string, Map<string, Entry>>();
// A second pane may join during backoff without changing the registered session set at all.
const backoffs = new Map<string, { until: number; attempt?: number }>();

export function forgetHiddenBackoffs(visible: ReadonlySet<string>): void {
  for (const id of backoffs.keys()) if (!visible.has(id)) backoffs.delete(id);
}

function milestone(sessionId: string, entry: Entry, stage: Stage, details: TranscriptReadDetails): void {
  if (entry.reported.has(stage) && entry.reported.get(stage) === details.attempt) return;
  entry.reported.set(stage, details.attempt);
  reportTranscriptRead(
    sessionId,
    entry.traceId,
    stage,
    { ...details, elapsedMs: performance.now() - entry.startedAt },
    emitReadDiagnostic
  );
}

export function beginSessionEntry(sessionId: string, pane: string, visit: number): () => void {
  const panes = entries.get(sessionId) ?? new Map<string, Entry>();
  if (panes.get(pane)?.visit === visit) return () => {};
  const entry: Entry = { visit, traceId: crypto.randomUUID(), startedAt: performance.now(), reported: new Map() };
  entries.set(sessionId, panes);
  panes.set(pane, entry);
  milestone(sessionId, entry, 'entry-start', {});
  const retry = backoffs.get(sessionId);
  if (retry) {
    milestone(sessionId, entry, 'follow-backoff', {
      retryMs: Math.max(0, retry.until - entry.startedAt),
      attempt: retry.attempt,
    });
  }
  return () => {
    if (panes.get(pane) !== entry) return;
    reportPaneEntry(sessionId, pane, visit, 'entry-left');
  };
}

export function reportSessionEntry(sessionId: string, stage: Stage, details: TranscriptReadDetails = {}): void {
  if (stage === 'follow-failed' && details.retryMs !== undefined) {
    backoffs.set(sessionId, { until: performance.now() + details.retryMs, attempt: details.attempt });
  } else if (stage === 'follow-start' || stage === 'follow-attached' || stage === 'follow-restoring') {
    backoffs.delete(sessionId);
  }
  const panes = entries.get(sessionId);
  if (!panes) return;
  for (const entry of panes.values()) milestone(sessionId, entry, stage, details);
}

export function reportPaneEntry(
  sessionId: string,
  pane: string,
  visit: number,
  stage: Stage,
  details: TranscriptReadDetails = {}
): void {
  const panes = entries.get(sessionId);
  const entry = panes?.get(pane);
  if (!panes || !entry || entry.visit !== visit) {
    if (stage === 'entry-waiting')
      reportTranscriptRead(sessionId, `entry-${visit}`, stage, details, emitReadDiagnostic);
    return;
  }
  if (stage === 'entry-retry') {
    for (const name of ['entry-covered', 'entry-unavailable', 'entry-retry', 'wait-expired'] as const) {
      entry.reported.delete(name);
    }
  }
  milestone(sessionId, entry, stage, details);
  if (stage === 'entry-visible' || stage === 'entry-left') {
    panes.delete(pane);
    if (!panes.size) entries.delete(sessionId);
  }
}

export function beginSessionReadTrace(sessionId: string): string {
  const traceId = crypto.randomUUID();
  reads.delete(sessionId);
  reads.set(sessionId, {
    traceId,
    startedAt: performance.now(),
    received: false,
    applied: false,
    settled: false,
    reported: new Set(),
  });
  for (const oldest of reads.keys()) {
    if (reads.size <= MAX_READ_TRACES) break;
    reads.delete(oldest);
  }
  reportTranscriptRead(sessionId, traceId, 'request-start', {}, emitReadDiagnostic);
  return traceId;
}

export function reportSessionRead(
  sessionId: string,
  stage: TranscriptReadDiagnostic['stage'],
  details: TranscriptReadDetails = {},
  traceId?: string
): void {
  const read = reads.get(sessionId);
  if (!read || (traceId && read.traceId !== traceId)) return;
  // A stuck read may be joined or receive a rejected replay repeatedly.
  const key = `${stage}:${details.attempt ?? ''}`;
  if (read.reported.has(key)) return;
  read.reported.add(key);
  reportTranscriptRead(
    sessionId,
    read.traceId,
    stage,
    {
      ...details,
      elapsedMs: performance.now() - read.startedAt,
    },
    emitReadDiagnostic
  );
}

export function settleSessionReadTrace(sessionId: string, traceId: string, hasLane: boolean): void {
  const read = reads.get(sessionId);
  if (!read || read.traceId !== traceId) return;
  read.settled = true;
  if (read.applied || hasLane) reads.delete(sessionId);
}

export function reportSessionReadFrame(
  update: { sessionId: string; snapshot: unknown; readTraceId?: string; frameSource?: string },
  phase: 'received' | 'applied' | 'rejected',
  durationMs = 0
): void {
  if (entries.has(update.sessionId) && update.snapshot && update.frameSource === 'live') {
    const { items, transcriptPreview } = update.snapshot as { items?: unknown; transcriptPreview?: boolean };
    if (!transcriptPreview) {
      reportSessionEntry(update.sessionId, `frame-${phase}`, {
        durationMs,
        itemCount: Array.isArray(items) ? items.length : 0,
      });
    }
  }
  const read = reads.get(update.sessionId);
  if (!read || (update.readTraceId && update.readTraceId !== read.traceId)) return;
  if (phase === 'received' && read.received) return;
  if (phase === 'applied' && read.applied) return;
  const items = (update.snapshot as { items?: unknown } | null)?.items;
  reportSessionRead(update.sessionId, `frame-${phase}`, {
    durationMs,
    hasLane: update.snapshot !== null,
    itemCount: Array.isArray(items) ? items.length : 0,
  });
  if (phase === 'received') read.received = true;
  if (phase === 'applied' && update.snapshot) {
    read.applied = true;
    if (read.settled) reads.delete(update.sessionId);
  }
}
