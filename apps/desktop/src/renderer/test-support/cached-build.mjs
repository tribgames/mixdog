// esbuild's `build` for the tests that bundle the renderer, through a cache shared by the test processes of one runner
// run (MIXDOG_TEST_BUNDLE_CACHE_DIR, under the run's scratch folder); without it every call is a plain esbuild build. An
// entry is found by all the build is given (options, stdin, plugin code, working directory, esbuild version) and served
// only while every file its metafile lists, every module a plugin loaded, and the package.json/tsconfig.json/
// jsconfig.json files esbuild consults beside them are what they were when it was built; otherwise it is rebuilt.
// Processes asking for one entry at once take turns on an exclusive lock file, so it is built once.
// Not detected: a file created during the run that shadows an import already resolved to another file.
// Plugins must not resolve by state outside their own source: an onResolve result is not checked again (onLoad is).
import { createHash, randomUUID } from 'node:crypto';
import { mkdirSync, readFileSync, renameSync, rmSync, statSync, utimesSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import * as esbuild from 'esbuild';
import { cssTouchHoverEsbuild } from '../../../scripts/css-touch-hover.ts';

// The app's own pictures, clips and fonts, which a bundle of any part of it can reach through a lazily loaded view. A test
// that draws one names a loader of its own for it.
const ASSET_LOADERS = Object.fromEntries(
  ['.svg', '.png', '.jpg', '.webp', '.gif', '.webm', '.woff', '.woff2', '.ttf'].map((kind) => [kind, 'empty'])
);
// Vite's `?worker` import, which esbuild has no meaning for: a class that starts nothing, after the caller's own plugins.
const idleWorkers = {
  name: 'idle-workers',
  setup(builder) {
    builder.onResolve({ filter: /\?worker$/ }, ({ path }) => ({ path, namespace: 'idle-worker' }));
    builder.onLoad({ filter: /.*/, namespace: 'idle-worker' }, () => ({ contents: 'export default class {}' }));
  },
};
const CONFIG_FILES = ['package.json', 'tsconfig.json', 'jsconfig.json'];
const WARNING_LEVELS = new Set(['warning', 'info', 'debug', 'verbose']);
// A holder that died is seen at the next look. One alive touches its lock at every beat; a lock untouched for the stall
// time (a holder that hangs, a dead holder's pid given to another process, a lock never filled in) is built past, well
// inside the shortest per-file limit of the lanes.
const HOLDER_LOOK_MS = 200;
const HOLDER_BEAT_MS = 4_000;
const HOLDER_STALL_MS = 20_000;
const decoder = new TextDecoder();
// Not among an entry's recorded loads: its output is given by the stylesheet, which the metafile lists, and by these.
const STYLE_SOURCES = ['css-touch-hover.ts', 'css-subject-buckets.ts'].map(
  (name) => new URL(`../../../scripts/${name}`, import.meta.url)
);
const withStyles = (options, plugins = options.plugins) => ({
  ...options,
  plugins: [...plugins, cssTouchHoverEsbuild],
});

const sha = (data) => createHash('sha256').update(data).digest('hex');

function canonical(value) {
  if (typeof value === 'function' || value instanceof RegExp) return `${value.constructor.name}:${value}`;
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === 'object')
    return Object.fromEntries(
      Object.keys(value)
        .sort()
        .map((name) => [name, canonical(value[name])])
    );
  return value;
}

/** The file's digest, or null when there is no file. */
function readDigest(path) {
  try {
    return sha(readFileSync(path));
  } catch (error) {
    if (error.code === 'ENOENT' || error.code === 'ENOTDIR') return null;
    throw error;
  }
}

const loadDigest = (result) =>
  result?.contents === undefined
    ? null
    : sha(
        JSON.stringify([
          result.loader ?? null,
          result.resolveDir ?? null,
          Buffer.from(result.contents).toString('base64'),
        ])
      );

/** The inputs the build read and the config files beside them (null: absent), with the newest one's write time; null
 *  when an input can no longer be read, which leaves the build uncacheable. */
function snapshot(metafile, workingDir) {
  const inputs = {};
  const configs = new Map();
  const dirs = new Set();
  let newest = 0;
  for (const input of Object.keys(metafile.inputs)) {
    // `<stdin>` is part of the key; `namespace:path` came from a plugin's onLoad, recorded separately.
    if (input === '<stdin>' || /^[^/\\:]{2,}:/.test(input)) continue;
    const path = resolve(workingDir, input);
    inputs[path] = readDigest(path);
    if (inputs[path] === null) return null;
    newest = Math.max(newest, statSync(path).mtimeMs);
    for (let dir = dirname(path); !dirs.has(dir); dir = dirname(dir)) {
      dirs.add(dir);
      for (const name of CONFIG_FILES) configs.set(join(dir, name), null);
      if (dirname(dir) === dir) break;
    }
  }
  for (const path of configs.keys()) {
    const digest = readDigest(path);
    configs.set(path, digest);
    if (digest !== null) newest = Math.max(newest, statSync(path).mtimeMs);
  }
  return { inputs, configs: Object.fromEntries(configs), newest };
}

async function loadsUnchanged(plugins = [], options, loads) {
  if (loads.length === 0) return true;
  const handlers = [];
  for (const plugin of plugins) {
    const list = [];
    await plugin.setup({
      initialOptions: options,
      esbuild,
      onLoad: (filter, callback) => list.push({ filter, callback }),
      onResolve() {},
      onStart() {},
      onEnd() {},
      onDispose() {},
      resolve: () => Promise.reject(new Error('not resolved while checking a cached bundle')),
    });
    handlers.push(list);
  }
  for (const load of loads) {
    let result;
    for (const { filter, callback } of handlers[load.plugin] ?? []) {
      if (filter.namespace !== undefined && filter.namespace !== load.namespace) continue;
      if (!new RegExp(filter.filter.source, filter.filter.flags).test(load.path)) continue;
      result = await callback({ path: load.path, namespace: load.namespace, suffix: load.suffix, with: {} });
      if (result?.contents !== undefined) break;
    }
    if (loadDigest(result) !== load.digest) return false;
  }
  return true;
}

function toResult(entry, options) {
  return {
    errors: entry.errors,
    warnings: entry.warnings,
    outputFiles: entry.outputFiles.map(({ path, contents }) => {
      const bytes = Buffer.from(contents, 'base64');
      const data = new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.length);
      return {
        path,
        contents: data,
        get text() {
          return decoder.decode(data);
        },
      };
    }),
    ...(options.metafile ? { metafile: entry.metafile } : {}),
  };
}

async function lookup(file, options) {
  let entry;
  try {
    entry = JSON.parse(readFileSync(file, 'utf8'));
  } catch (error) {
    if (error.code === 'ENOENT') return null;
    throw error;
  }
  for (const [path, digest] of Object.entries(entry.inputs)) {
    const now = readDigest(path);
    if (now === null || now !== digest) return null;
  }
  // A config file absent then and absent now is unchanged.
  for (const [path, digest] of Object.entries(entry.configs)) if (readDigest(path) !== digest) return null;
  if (!(await loadsUnchanged(options.plugins, options, entry.loads))) return null;
  // esbuild printed these when it built the entry; a caller served from the cache sees them the same way.
  if (entry.warnings.length > 0 && WARNING_LEVELS.has(options.logLevel ?? 'warning')) {
    const color = options.color ?? process.stderr.isTTY === true;
    process.stderr.write((await esbuild.formatMessages(entry.warnings, { kind: 'warning', color })).join(''));
  }
  return toResult(entry, options);
}

async function buildAndStore(file, options) {
  const loads = [];
  const plugins = options.plugins.map((plugin, index) => ({
    name: plugin.name,
    setup: (builder) =>
      plugin.setup({
        ...builder,
        onLoad: (filter, callback) =>
          builder.onLoad(filter, async (args) => {
            const result = await callback(args);
            if (result?.contents !== undefined)
              loads.push({
                plugin: index,
                namespace: args.namespace,
                path: args.path,
                suffix: args.suffix,
                digest: loadDigest(result),
              });
            return result;
          }),
      }),
  }));
  // The file system's clock: a file written in this very millisecond counts as written during the build.
  const startedAt = Date.now();
  const result = await esbuild.build({ ...withStyles(options, plugins), metafile: true });
  const files = snapshot(result.metafile, options.absWorkingDir ?? process.cwd());
  const entry = {
    ...files,
    loads,
    errors: result.errors,
    warnings: result.warnings,
    outputFiles: result.outputFiles.map((output) => ({
      path: output.path,
      contents: Buffer.from(output.contents).toString('base64'),
    })),
    ...(options.metafile ? { metafile: result.metafile } : {}),
  };
  // An input gone since, or written while esbuild read it, may not be what was bundled: such an entry is not kept.
  if (files && files.newest < startedAt) {
    const temporary = `${file}.${process.pid}.${randomUUID()}.tmp`;
    writeFileSync(temporary, JSON.stringify(entry));
    try {
      renameSync(temporary, file);
    } catch {
      // Another process holds the entry open: the bundle is still this build's, only not kept.
      rmSync(temporary, { force: true });
    }
  }
  return toResult(entry, options);
}

function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error.code === 'EPERM';
  }
}

/** 'released' once the holder removed its lock; 'dead' or 'stalled' when the waiter should build for itself. */
async function waitForHolder(lock, stallMs) {
  let beat;
  let since = performance.now();
  for (;;) {
    let holder = 0;
    let touched;
    try {
      touched = statSync(lock).mtimeMs;
      holder = Number(readFileSync(lock, 'utf8'));
    } catch (error) {
      if (error.code === 'ENOENT') return 'released';
      // On Windows, a lock its holder is deleting: looked at again until it is gone.
      if (error.code !== 'EPERM' && error.code !== 'EACCES') throw error;
    }
    // An empty lock is one being written by a holder that has just taken it.
    if (holder > 0 && !alive(holder)) return 'dead';
    if (touched !== beat) {
      beat = touched;
      since = performance.now();
    }
    if (performance.now() - since >= stallMs) return 'stalled';
    await delay(HOLDER_LOOK_MS);
  }
}

/** esbuild's `build(options)` (`write: false`), served from `cacheDir` while nothing it read has changed. */
export async function build(
  given,
  { cacheDir = process.env.MIXDOG_TEST_BUNDLE_CACHE_DIR, stallMs = HOLDER_STALL_MS } = {}
) {
  const options = {
    ...given,
    // The app's parts import their own styles: esbuild puts them in a second file, for which the first needs a name.
    ...(given.outdir || given.outfile ? {} : { outfile: 'bundle.js' }),
    loader: { ...ASSET_LOADERS, ...given.loader },
    plugins: [...(given.plugins ?? []), idleWorkers],
  };
  if (options.write !== false) throw new Error('cached build: only write: false builds are cached');
  if (!cacheDir) return esbuild.build(withStyles(options));
  const styles = STYLE_SOURCES.map(readDigest);
  const key = sha(JSON.stringify(canonical({ esbuild: esbuild.version, cwd: process.cwd(), styles, options })));
  const file = join(cacheDir, `${key}.json`);
  const lock = join(cacheDir, `${key}.lock`);
  for (;;) {
    const hit = await lookup(file, options);
    if (hit) return hit;
    mkdirSync(cacheDir, { recursive: true });
    try {
      writeFileSync(lock, String(process.pid), { flag: 'wx' });
    } catch (error) {
      // EPERM/EACCES: on Windows, a lock its holder is deleting.
      if (!['EEXIST', 'EPERM', 'EACCES'].includes(error.code)) throw error;
      // A dead holder's lock stays: removing it could remove a live successor's.
      if ((await waitForHolder(lock, stallMs)) === 'released') continue;
      return buildAndStore(file, options);
    }
    const beating = setInterval(() => {
      try {
        utimesSync(lock, new Date(), new Date());
      } catch {
        // The lock is gone or busy: the next beat tries again.
      }
    }, HOLDER_BEAT_MS);
    try {
      return (await lookup(file, options)) ?? (await buildAndStore(file, options));
    } finally {
      clearInterval(beating);
      rmSync(lock, { force: true });
    }
  }
}

/** A build plugin that leaves every lazily imported chunk out of the bundle. */
export const noLazyChunks = {
  name: 'no-lazy-chunks',
  setup(builder) {
    builder.onResolve({ filter: /.*/ }, (args) =>
      args.kind === 'dynamic-import' ? { path: args.path, external: true } : null
    );
  },
};

/** A build plugin that leaves only the panes' chunks (editor, diff, terminal, browser) out of the bundle: a test that opens
 *  no pane has no use for Monaco and xterm. */
export const noPaneChunks = {
  name: 'no-pane-chunks',
  setup(builder) {
    builder.onResolve({ filter: /.*/ }, ({ kind, importer, path }) =>
      kind === 'dynamic-import' && /[\\/]lazy-widgets\.ts$/.test(importer) ? { path, external: true } : null
    );
  },
};
