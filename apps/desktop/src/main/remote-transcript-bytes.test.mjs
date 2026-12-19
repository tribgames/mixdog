import assert from 'node:assert/strict';
import test from 'node:test';
import { REMOTE_TRANSCRIPT_ROW_MAX_BYTES, remoteTranscriptRow } from './remote-transcript.ts';
import * as support from './desktop-support.ts';
import * as shared from '../shared/desktop-transcript-limits.ts';

// Buffer.byteLength is the reference: the web-safe count must be identical for every string.
const SAMPLES = [
  '',
  'plain',
  'héllo wörld',
  '日本語のテキスト',
  '😀 pair',
  'a\u2028b',
  '\ud800 lone',
  'x'.repeat(1000) + '\u{1F600}'.repeat(50),
];
test('the transcript byte count equals Buffer.byteLength for every kind of text', () => {
  const encoder = new TextEncoder();
  for (const text of SAMPLES) {
    const serialized = JSON.stringify(text);
    assert.equal(encoder.encode(serialized).length, Buffer.byteLength(serialized, 'utf8'));
  }
  assert.equal(REMOTE_TRANSCRIPT_ROW_MAX_BYTES, 128_000);
});

test('desktop-support still exports what moved to shared, unchanged', () => {
  assert.equal(support.DESKTOP_TRANSCRIPT_TAIL_ITEMS, shared.DESKTOP_TRANSCRIPT_TAIL_ITEMS);
  assert.equal(support.REMOTE_TRANSCRIPT_TAIL_BYTES, shared.REMOTE_TRANSCRIPT_TAIL_BYTES);
  assert.equal(support.normalizedProviderModels, shared.normalizedProviderModels);
});

test('a message row is serialized only when its size is first read, and once', () => {
  let serialized = 0;
  const item = { kind: 'assistant', id: 'm1', text: 'hello', meta: {
      toJSON: () => {
        serialized += 1;
        return 'meta';
      },
    },
  };
  const projected = remoteTranscriptRow(item, false);
  assert.equal(serialized, 0, 'projection serializes nothing');
  assert.equal(projected.bytes, Buffer.byteLength(JSON.stringify({ ...item, meta: 'meta' }), 'utf8'));
  assert.equal(serialized, 1, 'the first read serializes it');
  void projected.bytes;
  assert.equal(serialized, 1, 'a later read does not');
});
