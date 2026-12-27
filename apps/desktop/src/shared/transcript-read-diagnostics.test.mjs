import assert from 'node:assert/strict';
import test from 'node:test';
import { normalizeTranscriptReadDiagnostic } from './transcript-read-diagnostics.ts';

test('read diagnostics retain bounded correlation/timing evidence without user data', () => {
  const diagnostic = normalizeTranscriptReadDiagnostic({
    kind: 'transcript-read',
    sessionId: 'sess_A',
    traceId: 'read-1',
    stage: 'host-read-result',
    atMs: 1_800_000_000_000,
    durationMs: 23.456,
    retryMs: 500,
    elapsedMs: Infinity,
    itemCount: 12,
    accepted: true,
    hasLane: false,
    attempt: 1,
    text: 'private transcript',
    token: 'credential',
    error: 'private file path',
  });
  assert.deepEqual(diagnostic, {
    kind: 'transcript-read',
    sessionId: 'sess_A',
    traceId: 'read-1',
    stage: 'host-read-result',
    atMs: 1_800_000_000_000,
    durationMs: 23.5,
    retryMs: 500,
    itemCount: 12,
    accepted: true,
    hasLane: false,
    attempt: 1,
  });
  for (const change of [
    { traceId: 'x'.repeat(161) },
    { sessionId: 'a\nb' },
    { stage: 'private transcript' },
    { atMs: NaN },
  ])
    assert.equal(normalizeTranscriptReadDiagnostic({ ...diagnostic, ...change }), null);
});
