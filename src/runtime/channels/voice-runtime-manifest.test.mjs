import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

test('voice manifest pins the Silero VAD model the server loads', async () => {
  const manifest = JSON.parse(await readFile(new URL('./data/voice-runtime-manifest.json', import.meta.url), 'utf8'));
  assert.equal(manifest.vad.filename, 'ggml-silero-v5.1.2.bin');
  assert.match(manifest.vad.sha256, /^[0-9a-f]{64}$/);
  assert.equal(manifest.vad.size, 885098);
  assert.match(
    manifest.vad.url,
    /^https:\/\/huggingface\.co\/ggml-org\/whisper-vad\/resolve\/main\/ggml-silero-v5\.1\.2\.bin$/
  );
});
