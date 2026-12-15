// A read trace contains identifiers and timings, never transcript/tool content.
export const TRANSCRIPT_READ_STAGES = [
  'request-start',
  'request-joined',
  'request-result',
  'request-failed',
  'wait-expired',
  'frame-received',
  'frame-rejected',
  'frame-applied',
  'host-start',
  'host-read-start',
  'host-read-result',
  'host-projected',
  'host-published',
  'host-failed',
  'service-send',
  'service-unchanged',
  'service-hidden',
  'service-syncing',
  'main-received',
  'main-resync',
  'ipc-send',
  'ipc-unchanged',
  'ipc-hidden',
  'entry-start',
  'visible-register',
  'visible-retry',
  'follow-start',
  'follow-joined',
  'follow-release',
  'follow-restoring',
  'follow-failed',
  'follow-backoff',
  'follow-attached',
  'follow-snapshot',
  'follow-replay',
  'follow-replayed',
  'follow-lost',
  'entry-lane',
  'entry-covered',
  'entry-unavailable',
  'entry-retry',
  'entry-ready',
  'entry-visible',
  'entry-left',
  // A visit still waiting for history or for its rows to be shown (use-conversation-timeline.ts).
  'entry-waiting',
] as const;

/** What an `entry-waiting` visit still waits on, by name: each one the visit itself holds. */
export const TRANSCRIPT_ENTRY_WAITS = [
  // Only a stored preview is in hand, no live lane.
  'preview',
  // The list is held one frame behind the cover.
  'list-held',
  // The reader's place is not among the rows yet (a list not mounted before stays unmounted).
  'reader-place',
  // No list is mounted for another reason.
  'list-unmounted',
  // A read of older rows is out (a pane with no row yet), or the rows around a record.
  'read-older',
  'read-around',
  // The reveal has not looked at the rows yet.
  'not-sampled',
  // What the reveal's last look found: its elements missing, the reader not where the visit puts it.
  'refs',
  'reader',
  // The rows in view not yet at their final boxes: a body still to parse, sizes to relearn, the dock's current height not
  // yet the list's inset, visible list geometry/window not yet committed, a font the rows in view use still loading.
  'parse',
  'relearn',
  'dock-inset',
  'layout',
  'font',
] as const;
export type TranscriptEntryWait = (typeof TRANSCRIPT_ENTRY_WAITS)[number];

export interface TranscriptReadDiagnostic {
  kind: 'transcript-read';
  sessionId: string;
  traceId: string;
  stage: (typeof TRANSCRIPT_READ_STAGES)[number];
  atMs: number;
  elapsedMs?: number;
  durationMs?: number;
  retryMs?: number;
  itemCount?: number;
  attempt?: number;
  accepted?: boolean;
  hasLane?: boolean;
  waits?: TranscriptEntryWait[];
}

export function transcriptReadTraceId(value: unknown): string | undefined {
  return typeof value === 'string' && /^[A-Za-z0-9_-]{1,160}$/.test(value) ? value : undefined;
}

export function normalizeTranscriptReadDiagnostic(value: unknown): TranscriptReadDiagnostic | null {
  if (!value || typeof value !== 'object') return null;
  const input = value as Record<string, unknown>;
  const sessionId = transcriptReadTraceId(input.sessionId);
  const traceId = transcriptReadTraceId(input.traceId);
  if (
    input.kind !== 'transcript-read' ||
    !sessionId ||
    !traceId ||
    !TRANSCRIPT_READ_STAGES.includes(input.stage as TranscriptReadDiagnostic['stage']) ||
    typeof input.atMs !== 'number' ||
    !Number.isFinite(input.atMs) ||
    input.atMs < 0
  )
    return null;
  const result: TranscriptReadDiagnostic = {
    kind: 'transcript-read',
    sessionId,
    traceId,
    stage: input.stage as TranscriptReadDiagnostic['stage'],
    atMs: Math.min(Number.MAX_SAFE_INTEGER, input.atMs),
  };
  for (const field of ['elapsedMs', 'durationMs', 'retryMs', 'itemCount', 'attempt'] as const) {
    const number = input[field];
    if (typeof number === 'number' && Number.isFinite(number) && number >= 0) {
      result[field] = Math.min(Number.MAX_SAFE_INTEGER, Math.round(number * 10) / 10);
    }
  }
  for (const field of ['accepted', 'hasLane'] as const) {
    if (typeof input[field] === 'boolean') result[field] = input[field];
  }
  if (Array.isArray(input.waits)) {
    result.waits = TRANSCRIPT_ENTRY_WAITS.filter((wait) => (input.waits as unknown[]).includes(wait));
  }
  return result;
}

export type TranscriptReadDetails = Partial<
  Pick<
    TranscriptReadDiagnostic,
    'elapsedMs' | 'durationMs' | 'retryMs' | 'itemCount' | 'attempt' | 'accepted' | 'hasLane' | 'waits'
  >
>;

let diagnosticSink = (diagnostic: TranscriptReadDiagnostic): void => {
  console.info(`[transcript-read] ${JSON.stringify(diagnostic)}`);
};

export function setTranscriptReadDiagnosticSink(sink: (diagnostic: TranscriptReadDiagnostic) => void): () => void {
  const previous = diagnosticSink;
  diagnosticSink = sink;
  return () => {
    if (diagnosticSink === sink) diagnosticSink = previous;
  };
}

export function reportTranscriptRead(
  sessionId: string,
  traceId: unknown,
  stage: TranscriptReadDiagnostic['stage'],
  details: TranscriptReadDetails = {},
  emit: (diagnostic: TranscriptReadDiagnostic) => void = diagnosticSink
): void {
  try {
    const diagnostic = normalizeTranscriptReadDiagnostic({
      ...details,
      kind: 'transcript-read',
      sessionId,
      traceId,
      stage,
      atMs: Date.now(),
    });
    if (diagnostic) emit(diagnostic);
  } catch {
    /* Diagnostic sinks never change read or delivery outcomes. */
  }
}
