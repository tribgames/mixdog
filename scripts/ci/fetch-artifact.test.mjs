import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { createWriteStream, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

import { fetchArtifact } from './fetch-artifact.mjs';

const BLOCK = 1000;
const bytes = randomBytes(10 * BLOCK + 7);
const digest = `sha256:${createHash('sha256').update(bytes).digest('hex')}`;

/** The API and the blob store behind its redirect; `blob` and `zip` (the address request) may answer a request themselves. */
async function served(t, { recorded = digest, blob = () => false, zip = () => false } = {}) {
  const seen = { ranges: [], blobTokens: [], addresses: 0 };
  const server = createServer((request, response) => {
    const url = new URL(request.url, 'http://host');
    if (url.pathname === '/blob') {
      const [, from, to] = /^bytes=(\d+)-(\d+)$/.exec(request.headers.range).map(Number);
      seen.ranges.push(from);
      seen.blobTokens.push(request.headers.authorization);
      if (blob({ from, to, address: Number(url.searchParams.get('address')), response })) return;
      response.writeHead(206).end(bytes.subarray(from, to + 1));
      return;
    }
    assert.equal(request.headers.authorization, 'Bearer token');
    if (url.pathname === '/repos/o/r/actions/artifacts/7/zip') {
      seen.addresses += 1;
      if (zip({ address: seen.addresses, response })) return;
      response
        .writeHead(302, { location: `http://localhost:${server.address().port}/blob?address=${seen.addresses}` })
        .end();
      return;
    }
    assert.equal(url.pathname, '/repos/o/r/actions/artifacts/7');
    response.end(JSON.stringify({ size_in_bytes: bytes.length, digest: recorded }));
  });
  await new Promise((done) => server.listen(0, 'localhost', done));
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  return { api: `http://localhost:${server.address().port}`, seen };
}

async function fetched(t, { stall, ...answers } = {}) {
  const { api, seen } = await served(t, answers);
  const dir = mkdtempSync(join(tmpdir(), 'fetch-artifact-'));
  const file = join(dir, 'archive');
  const out = createWriteStream(file);
  // A run refused before its first byte leaves the file still opening.
  t.after(async () => {
    if (!out.closed) await new Promise((done) => out.destroy().once('close', done));
    rmSync(dir, { recursive: true, force: true });
  });
  const run = fetchArtifact({ api, repository: 'o/r', id: 7, token: 'token', out, block: BLOCK, pause: 0, stall });
  return { run, file, seen };
}

test('the file is put together from ranges, each asked for once, and the token stays with the API', async (t) => {
  const { run, file, seen } = await fetched(t);
  assert.equal(await run, bytes.length);
  assert.ok(readFileSync(file).equals(bytes));
  assert.deepEqual(
    seen.ranges.sort((a, b) => a - b),
    Array.from({ length: 11 }, (_, index) => index * BLOCK)
  );
  assert.deepEqual([...new Set(seen.blobTokens)], [undefined]);
  assert.equal(seen.addresses, 8, 'an address per connection');
});

test('a block that breaks off is fetched again, from a new address', async (t) => {
  const asked = [];
  const { run, file } = await fetched(t, {
    blob: ({ from, address, response }) => {
      if (from !== 3 * BLOCK || asked.push(address) > 1) return false;
      response.writeHead(206, { 'content-length': BLOCK });
      response.write(bytes.subarray(from, from + 10), () => response.destroy());
      return true;
    },
  });
  await run;
  assert.equal(asked.length, 2);
  assert.notEqual(asked[0], asked[1]);
  assert.ok(readFileSync(file).equals(bytes));
});

test('a silent connection is given up, before the headers or between chunks, and a slow one is not', {
  timeout: 30_000,
}, async (t) => {
  const stall = 1000;
  // The silence limits run on a clock the test moves.
  const limits = new Set();
  const { setTimeout: arm, clearTimeout: disarm } = globalThis;
  t.mock.method(globalThis, 'setTimeout', (run, ms, ...rest) => {
    if (ms !== stall) return arm(run, ms, ...rest);
    const limit = {
      left: ms,
      heard: 0,
      run,
      refresh() {
        limit.left = ms;
        limit.heard += 1;
      },
    };
    limits.add(limit);
    return limit;
  });
  t.mock.method(globalThis, 'clearTimeout', (timer) => limits.delete(timer) || disarm(timer));
  const pass = (ms) => {
    for (const limit of [...limits]) {
      limit.left -= ms;
      if (limit.left > 0) continue;
      limits.delete(limit);
      limit.run();
    }
  };
  const until = async (ready) => {
    while (!ready()) await new Promise((resolve) => setImmediate(resolve));
  };

  const asked = { 3: [], 5: [], 7: [] };
  let slow;
  const { run, file, seen } = await fetched(t, {
    stall,
    blob: ({ from, address, response }) => {
      const requests = asked[from / BLOCK];
      if (!requests || requests.push(address) > 1) return false;
      if (from === 5 * BLOCK) return true;
      response.writeHead(206, { 'content-length': BLOCK });
      if (from === 3 * BLOCK) return response.write(bytes.subarray(from, from + 10)) || true;
      slow = response;
      return true;
    },
  });
  const heard = (open) => open.reduce((sum, limit) => sum + limit.heard, 0);
  // Every other block is in, and block 3 was heard twice: its headers and its only chunk.
  await until(() => seen.ranges.length === 11 && limits.size === 3 && heard([...limits]) === 2);
  const open = [...limits];
  // 1.5 s in all, 0.25 s between two chunks
  for (let sent = 0; sent < 5; sent += 1) {
    pass(250);
    const at = 7 * BLOCK + sent * 200;
    slow.write(bytes.subarray(at, at + 200));
    await until(() => heard(open) >= 4 + sent);
  }
  pass(250);
  slow.end();
  await run;
  assert.ok(readFileSync(file).equals(bytes));
  for (const block of [3, 5]) {
    assert.equal(asked[block].length, 2, `block ${block}`);
    assert.notEqual(asked[block][0], asked[block][1], `block ${block}`);
  }
  assert.equal(asked[7].length, 1);
});

test('an address request that fails costs an attempt of one block only', async (t) => {
  const failures = t.mock.method(console, 'error', () => {});
  const { run, file, seen } = await fetched(t, {
    zip: ({ address, response }) => address === 1 && Boolean(response.writeHead(500).end()),
  });
  await run;
  assert.ok(readFileSync(file).equals(bytes));
  assert.equal(seen.addresses, 9);
  assert.deepEqual(
    failures.mock.calls.map(({ arguments: [line] }) => line.replace(/bytes \d+-\d+/, 'a block')),
    ['[fetch-artifact] a block: HTTP 500 for the download address (attempt 1/5)']
  );
});

test('an address that never serves a block fails the download and names the block', async (t) => {
  const { run } = await fetched(t, {
    blob: ({ from, response }) => from === 0 && Boolean(response.writeHead(403).end()),
  });
  await assert.rejects(run, /bytes 0-999: HTTP 403 for a range \(attempt 5\/5\)/);
});

test('bytes other than the ones uploaded are refused, and so is an artifact without a recorded digest', async (t) => {
  const other = await fetched(t, { recorded: `sha256:${'0'.repeat(64)}` });
  await assert.rejects(other.run, /arrived as sha256 [0-9a-f]{64}, its upload was 0{64}/);
  const none = await fetched(t, { recorded: null });
  await assert.rejects(none.run, /records no sha256/);
});

test('the program writes the bytes to its standard output alone, and ends with an error when they are not the ones uploaded', async (t) => {
  const program = async (answers) => {
    const { api } = await served(t, answers);
    const env = { ...process.env, GITHUB_API_URL: api, GITHUB_REPOSITORY: 'o/r', GH_TOKEN: 'token' };
    const script = fileURLToPath(new URL('./fetch-artifact.mjs', import.meta.url));
    return promisify(execFile)(process.execPath, [script, '7'], { env, encoding: 'buffer' });
  };
  assert.ok((await program()).stdout.equals(bytes));
  await assert.rejects(program({ recorded: `sha256:${'0'.repeat(64)}` }), { code: 1 });
});
