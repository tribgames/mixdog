// The phone page's adapter table as the bundler builds it: vite resolves the `remote-protocol-*.ts` glob in remote-shim-adapters.ts,
// and every file the glob matches must hand the router an adapter (a file without one made createProtocolRouter throw at start).
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build } from 'vite';

const here = dirname(fileURLToPath(import.meta.url));
globalThis.window ??= {
  setTimeout: () => 0,
  clearTimeout() {},
  addEventListener() {},
  location: { href: 'http://localhost/' },
};

let bundled;
const bundledTable = () => (bundled ??= buildTable());

async function buildTable() {
  const result = await build({
    configFile: false,
    logLevel: 'silent',
    root: here,
    build: {
      write: false,
      minify: false,
      lib: { entry: resolve(here, 'remote-shim-adapters.ts'), formats: ['es'], fileName: 'adapters' },
      rollupOptions: { external: [/^node:/] },
    },
  });
  const output = (Array.isArray(result) ? result[0] : result).output.find(
    (chunk) => chunk.type === 'chunk' && chunk.isEntry
  );
  const dir = mkdtempSync(join(tmpdir(), 'phone-adapters-'));
  try {
    const file = join(dir, 'adapters.mjs');
    writeFileSync(file, output.code);
    return (await import(pathToFileURL(file).href)).bundledPhoneAdapters();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

// Names the shim calls that no adapter claims yet. A call to one rejects with UnclaimedNodeMethodError. Claiming one removes it here.
const UNCLAIMED_ON_THIS_LINE = [];

test('the router builds over the bundled table, which holds every request name the shim can call', async () => {
  const { createProtocolRouter } = await import('./remote-shim-protocol.ts');
  const adapters = await bundledTable();
  const ready = Promise.resolve();
  createProtocolRouter(adapters, {
    host: { ctx: {}, client: () => ({}), declareLane() {} },
    started: () => ready,
    synced: () => ready,
    probe() {},
    silentSince: () => false,
  });
  const held = new Set(
    adapters.flatMap((adapter) => [...Object.keys(adapter.calls ?? {}), ...Object.keys(adapter.fires ?? {})])
  );
  // Read from the source: a member reaches only the request its arguments and the peer's flags pick, so calling the
  // members would not list every name.
  const api = readFileSync(join(here, 'remote-shim-api.ts'), 'utf8');
  const named = [...api.matchAll(/\b(?:call|fire)(?:<[^()]*?>)?\(\s*'([A-Za-z]+)'/g)].map((match) => match[1]);
  assert.ok(named.length > 100, `the shim names ${named.length} requests`);
  assert.deepEqual(
    [...new Set(named)].filter((name) => !held.has(name)),
    UNCLAIMED_ON_THIS_LINE
  );
});
