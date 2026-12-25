// jsdom as one file for the test processes. The package is 883 small files, and resolving, reading and compiling them took
// more of a renderer test file's time than its tests; the code is the same, and each process still runs its own copy.
// The desktop package's npm `pretest` scripts run this file to make it; without it a test process loads the package itself.
import { createHash } from 'node:crypto';
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  utimesSync,
  writeFileSync,
} from 'node:fs';
import { createRequire } from 'node:module';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { STALE_TEMP_MS } from '../../../scripts/lib/stale-temp.mjs';

const packageRequire = createRequire(new URL('../package.json', import.meta.url));
const modules = realpathSync(fileURLToPath(new URL('../node_modules', import.meta.url)));

const DAY_MS = 24 * 60 * 60 * 1000;

// Every install rewrites the lock file npm keeps in node_modules, whichever dependency of jsdom it changed.
function bundlePath() {
  const { mtimeMs, size } = statSync(join(modules, '.package-lock.json'));
  const recipe = readFileSync(fileURLToPath(import.meta.url));
  const key = createHash('sha256')
    .update(`${process.version} ${modules} ${mtimeMs} ${size} `)
    .update(recipe)
    .digest('hex')
    .slice(0, 16);
  // As test-tsx.mjs: a shared or read-only dependency junction can use a checkout-owned cache.
  const root = process.env.MIXDOG_TEST_TSX_CACHE_DIR
    ? resolve(process.env.MIXDOG_TEST_TSX_CACHE_DIR)
    : join(modules, '.cache', 'mixdog-tests');
  return join(root, 'jsdom', `${key}.cjs`);
}

// jsdom finds its style sheet and its synchronous-request worker beside its own files: they stay where they are.
const ownFiles = {
  name: 'own-files',
  setup(builder) {
    builder.onLoad({ filter: /[\\/]jsdom[\\/]lib[\\/].*\.js$/ }, ({ path }) => ({
      contents: readFileSync(path, 'utf8')
        .replace(/require\.resolve\("([^"]+)"\)/g, (_, name) => JSON.stringify(createRequire(path).resolve(name)))
        .replace(/\b__dirname\b/g, JSON.stringify(dirname(path))),
    }));
  },
};

// Some tests reach the implementation behind an element through this internal module, which has to be the bundle's own copy.
const UTILS = 'jsdom/lib/jsdom/living/generated/utils.js';
const UTILS_KEY = "Symbol.for('mixdog.jsdom-utils')";
const ENTRY = `const api = require('jsdom');
Object.defineProperty(api, ${UTILS_KEY}, { value: require('${UTILS}') });
module.exports = api;`;
const utilsPath = (file) => file.replace(/\.cjs$/, '.utils.cjs');

async function buildBundle(file) {
  const esbuild = await import('esbuild');
  const temporary = `${file}.${process.pid}.tmp`;
  const temporaryUtils = `${temporary}.utils`;
  mkdirSync(dirname(file), { recursive: true });
  try {
    await esbuild.build({
      stdin: { resolveDir: fileURLToPath(new URL('..', import.meta.url)), contents: ENTRY },
      outfile: temporary,
      bundle: true,
      platform: 'node',
      format: 'cjs',
      keepNames: true,
      external: ['canvas'],
      plugins: [ownFiles],
      logLevel: 'error',
      // Node reads the names an ES module can import from the text; a bundle's own export names none.
      footer: { js: `0 && (module.exports = { ${Object.keys(packageRequire('jsdom')).join(', ')} });` },
    });
    writeFileSync(temporaryUtils, `module.exports = require('./${basename(file)}')[${UTILS_KEY}];\n`);
    renameSync(temporaryUtils, utilsPath(file));
    renameSync(temporary, file);
  } finally {
    await esbuild.stop();
    for (const left of [temporary, temporaryUtils]) rmSync(left, { force: true });
  }
  // Checkouts with other packages or another Node share the folder: only what no run has taken for days goes.
  for (const name of readdirSync(dirname(file))) {
    const other = join(dirname(file), name);
    const taken = statSync(other, { throwIfNoEntry: false })?.mtimeMs ?? 0;
    if (Date.now() - taken > STALE_TEMP_MS) rmSync(other, { force: true });
  }
}

// Whether the bundle is there; one last taken a day ago or more is marked as taken now.
function takeBundle(file) {
  if (!existsSync(file)) return false;
  if (Date.now() - statSync(file).mtimeMs < DAY_MS) return true;
  const now = new Date();
  for (const path of [file, utilsPath(file)]) utimesSync(path, now, now);
  return true;
}

/** What to load for each jsdom specifier; empty when no bundle was made. */
export function jsdomBundleUrls() {
  const file = bundlePath();
  if (!takeBundle(file)) return new Map();
  // Node keys a CommonJS module by its real path: imported by a path through a node_modules junction, it stays empty.
  const real = realpathSync(file);
  return new Map([
    ['jsdom', pathToFileURL(real).href],
    [UTILS, pathToFileURL(utilsPath(real)).href],
  ]);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const file = bundlePath();
  if (!takeBundle(file)) await buildBundle(file);
}
