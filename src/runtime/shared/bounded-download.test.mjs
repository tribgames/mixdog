import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { streamResponseToFile } from './bounded-download.mjs';

function downloadPath(t) {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-bounded-download-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return join(root, 'payload.bin');
}

test('bounded downloads enforce declared and streamed byte limits', async () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-bounded-download-'));
  try {
    const good = join(root, 'good.bin');
    await streamResponseToFile(
      new Response('hello', {
        headers: { 'content-length': '5' },
      }),
      good,
      { maxBytes: 5, expectedBytes: 5, label: 'fixture' }
    );
    assert.equal(readFileSync(good, 'utf8'), 'hello');

    const oversized = join(root, 'oversized.bin');
    await assert.rejects(
      streamResponseToFile(new Response('too large'), oversized, {
        maxBytes: 3,
        label: 'fixture',
      }),
      /byte limit/
    );
    assert.equal(existsSync(oversized), false);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('non-numeric expected sizes and a missing limit are rejected before a destination is created', async (t) => {
  const path = downloadPath(t);
  for (const expectedBytes of [NaN, 'not-a-size']) {
    await assert.rejects(
      streamResponseToFile(new Response('hello'), path, {
        maxBytes: 10,
        expectedBytes,
        label: 'fixture',
      }),
      /expected byte size is invalid/
    );
    assert.equal(existsSync(path), false);
  }
  await assert.rejects(
    streamResponseToFile(new Response('hello'), path, { maxBytes: 0, label: 'fixture' }),
    /positive byte limit/
  );
  assert.equal(existsSync(path), false);
});

test('progress callback failures reject and clean up instead of crashing the process', (t) => {
  const path = downloadPath(t);
  const source = `
    import assert from 'node:assert/strict';
    import { existsSync } from 'node:fs';
    import { streamResponseToFile } from ${JSON.stringify(new URL('./bounded-download.mjs', import.meta.url).href)};
    for (const failAt of [1, 2]) {
      const failure = new Error('progress observer failed');
      let calls = 0;
      await assert.rejects(streamResponseToFile(new Response('hello'), process.env.DOWNLOAD_TEST_PATH, {
        maxBytes: 10,
        onProgress() { if (++calls === failAt) throw failure; },
      }), (error) => error === failure);
      assert.equal(existsSync(process.env.DOWNLOAD_TEST_PATH), false);
    }
  `;
  const result = spawnSync(process.execPath, ['--input-type=module', '-e', source], {
    env: { ...process.env, DOWNLOAD_TEST_PATH: path },
    encoding: 'utf8',
    timeout: 10_000,
  });
  assert.equal(result.status, 0, result.error?.message || result.stderr || result.stdout);
});
