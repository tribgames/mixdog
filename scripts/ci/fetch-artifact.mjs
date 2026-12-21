#!/usr/bin/env node
// Writes one artifact of this repository, uploaded as a file of its own (`archive: false`), to the standard output, read over
// several connections, and fails at its end when it is not the sha256 GitHub recorded at its upload: a reader of the pipe trusts
// what it got only after this program ended well (`pipefail`).
//
// actions/download-artifact reads an artifact over one connection. The 1.6 GB test archive took it 12 to 105 s on the hosted
// Linux legs, and the slowest download decided when the last leg ended (runs 50704211554 to 50875836956); in the same runs no
// cache entry of that order, which actions/cache reads over eight connections, came in under 55 MB/s. Written to a pipe, it is
// unpacked while it arrives: unpacking its 9 GB took the legs 19 to 42 s after the download.
//
// Usage: GH_TOKEN=<token with actions: read> node scripts/ci/fetch-artifact.mjs <artifact id>
import { createHash } from 'node:crypto';
import { createWriteStream } from 'node:fs';
import { pipeline } from 'node:stream/promises';
import { pathToFileURL } from 'node:url';

const CONNECTIONS = 8;
const BLOCK = 32 * 1024 * 1024;
// What actions/download-artifact allows a download that breaks off, and the silence after which it gives a download up.
const ATTEMPTS = 5;
const STALL = 30_000;

export async function fetchArtifact({ api, repository, id, token, out, block = BLOCK, pause = 1000, stall = STALL }) {
  const artifact = `${api}/repos/${repository}/actions/artifacts/${id}`;
  const headers = { Authorization: `Bearer ${token}`, Accept: 'application/vnd.github+json' };

  async function attempted(what, run) {
    for (let attempt = 1; ; attempt += 1) {
      try {
        return await run(attempt);
      } catch (error) {
        const reason = error.cause?.message ?? error.message;
        if (attempt === ATTEMPTS) throw new Error(`${what}: ${reason} (attempt ${attempt}/${ATTEMPTS})`);
        console.error(`[fetch-artifact] ${what}: ${reason} (attempt ${attempt}/${ATTEMPTS})`);
        await new Promise((done) => setTimeout(done, attempt * pause));
      }
    }
  }

  /** Ends the request `run` makes with the signal once `stall` ms pass without a call of `heard`. */
  async function watched(run) {
    const silence = new AbortController();
    const timer = setTimeout(() => silence.abort(new Error(`no data for ${stall / 1000} s`)), stall);
    try {
      return await run(silence.signal, () => timer.refresh());
    } finally {
      clearTimeout(timer);
    }
  }

  const record = await attempted(`artifact ${id}`, () =>
    watched(async (signal) => {
      const response = await fetch(artifact, { headers, signal });
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      return response.json();
    })
  );
  const size = record.size_in_bytes;
  const sha256 = /^sha256:([0-9a-f]{64})$/.exec(record.digest ?? '')?.[1];
  if (!sha256) throw new Error(`artifact ${id} records no sha256`);

  // The signed address the API redirects to lives for a short time and takes no token.
  const locate = () =>
    watched(async (signal) => {
      const response = await fetch(`${artifact}/zip`, { headers, redirect: 'manual', signal });
      await response.body?.cancel();
      const location = response.headers.get('location');
      if (response.status !== 302 || !location) throw new Error(`HTTP ${response.status} for the download address`);
      return location;
    });

  // Each connection has an address of its own, so one that fails costs only the block that asked for it.
  const signed = [];
  const read = (index) => {
    const start = index * block;
    const end = Math.min(start + block, size);
    const connection = index % CONNECTIONS;
    return attempted(`bytes ${start}-${end - 1}`, async (attempt) => {
      if (attempt > 1 || !signed[connection]) signed[connection] = await locate();
      return watched(async (signal, heard) => {
        const response = await fetch(signed[connection], { headers: { Range: `bytes=${start}-${end - 1}` }, signal });
        heard();
        if (response.status !== 206) {
          await response.body?.cancel();
          throw new Error(`HTTP ${response.status} for a range`);
        }
        const bytes = Buffer.allocUnsafe(end - start);
        let at = 0;
        for await (const chunk of response.body) {
          if (at + chunk.length > bytes.length) throw new Error('more bytes than the range');
          bytes.set(chunk, at);
          at += chunk.length;
          heard();
        }
        if (at !== bytes.length) throw new Error(`ended at byte ${start + at}`);
        return bytes;
      });
    });
  };

  async function* blocks() {
    const hash = createHash('sha256');
    const count = Math.ceil(size / block);
    const arriving = [];
    const ask = (index) => {
      if (index >= count) return;
      const bytes = read(index);
      // One that fails is reported when its turn comes.
      bytes.catch(() => {});
      arriving.push(bytes);
    };
    for (let index = 0; index < CONNECTIONS; index += 1) ask(index);
    for (let index = 0; index < count; index += 1) {
      const bytes = await arriving.shift();
      ask(index + CONNECTIONS);
      hash.update(bytes);
      yield bytes;
    }
    const actual = hash.digest('hex');
    if (actual !== sha256) throw new Error(`artifact ${id} arrived as sha256 ${actual}, its upload was ${sha256}`);
  }
  await pipeline(blocks, out);
  return size;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [id] = process.argv.slice(2);
  if (!/^\d+$/.test(id ?? '')) throw new Error('usage: fetch-artifact.mjs <artifact id>');
  const started = performance.now();
  const size = await fetchArtifact({
    api: process.env.GITHUB_API_URL,
    repository: process.env.GITHUB_REPOSITORY,
    id,
    token: process.env.GH_TOKEN,
    // process.stdout writes to a pipe synchronously, and the connections would stand still while its reader works.
    out: createWriteStream('', { fd: 1 }),
  });
  const seconds = (performance.now() - started) / 1000;
  console.error(`artifact ${id}: ${size} bytes in ${seconds.toFixed(1)} s (${(size / 1e6 / seconds).toFixed(0)} MB/s)`);
}
