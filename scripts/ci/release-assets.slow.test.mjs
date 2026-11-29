import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { POST_ASSET_DEFAULTS, postAsset, postAssetArgs, recordFile } from './release-assets.mjs';

const FINALIZE_MS = 2_500;
// One byte a second: only the silent finalize is too slow, never a slow upload.
const SHORT_IDLE_LIMIT = { bytesPerSec: 1, seconds: 1 };

test('production postAsset defaults set no curl idle-speed limit while keeping connect and overall timeouts', () => {
  assert.deepEqual(POST_ASSET_DEFAULTS, {
    connectTimeoutSec: 20,
    maxTimeSec: 150,
    idleLimit: null,
  });
  const args = postAssetArgs(
    '/tmp/package.deb',
    'https://uploads.github.com/repos/o/r/releases/1/assets?name=package.deb'
  );
  assert.equal(args[args.indexOf('--connect-timeout') + 1], '20');
  assert.equal(args[args.indexOf('--max-time') + 1], '150');
  for (const arg of args) {
    assert.doesNotMatch(arg, /^--speed-(?:limit|time)(?:=|$)/, `production curl args must not pass ${arg}`);
    assert.doesNotMatch(arg, /^-[^-]*[Yy]/, `production curl args must not pass ${arg}`);
  }
});

test('a silent finalization aborts under an injected idle limit and succeeds with production defaults', {
  timeout: 30_000,
}, async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'release-assets-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const file = join(dir, 'package.deb');
  writeFileSync(file, Buffer.alloc(4 * 1024 * 1024, 7));
  const timers = new Set();
  let completedUploads = 0;
  let resolveStallClosed;
  const stallClosed = new Promise((resolve) => {
    resolveStallClosed = resolve;
  });
  const server = createServer((req, res) => {
    const hash = createHash('sha256');
    let size = 0;
    req.on('data', (chunk) => {
      size += chunk.length;
      hash.update(chunk);
    });
    req.on('end', () => {
      completedUploads += 1;
      const params = new URL(req.url, 'http://127.0.0.1').searchParams;
      if (params.get('stall') === '1') {
        // Hold the response open until curl aborts on its idle limit; never race a server timer against curl.
        res.once('close', resolveStallClosed);
        return;
      }
      const asset = {
        name: params.get('name'),
        state: 'uploaded',
        size,
        digest: `sha256:${hash.digest('hex')}`,
      };
      const timer = setTimeout(() => {
        timers.delete(timer);
        if (!res.destroyed) res.writeHead(201, { 'Content-Type': 'application/json' }).end(JSON.stringify(asset));
      }, FINALIZE_MS);
      timers.add(timer);
      res.once('close', () => {
        clearTimeout(timer);
        timers.delete(timer);
      });
    });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  t.after(() => {
    for (const timer of timers) clearTimeout(timer);
    server.closeAllConnections();
    server.close();
  });
  const base = `http://127.0.0.1:${server.address().port}/assets?name=package.deb`;
  await assert.rejects(
    postAsset(file, `${base}&stall=1`, { idleLimit: SHORT_IDLE_LIMIT }),
    (error) => error.code === 28 && /Operation too slow/.test(error.stderr)
  );
  await stallClosed;
  assert.equal(completedUploads, 1, 'the idle limit aborted after the upload body finished');
  assert.deepEqual(JSON.parse(await postAsset(file, base)), { ...(await recordFile(file)), state: 'uploaded' });
  assert.equal(completedUploads, 2);
});
