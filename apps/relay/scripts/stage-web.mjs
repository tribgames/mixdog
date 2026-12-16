// Stage the built desktop renderer beside the relay for web-app deployment, with text assets precompressed (brotli) here rather than on the VPS. Build filenames carry a content hash, so compressed output is reusable across deploys.
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, extname, join, relative, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { brotliCompress, constants } from 'node:zlib';
import { HASHED_ASSET_NAME } from '../lib/hashed-asset-name.mjs';
import { inspectRenderer } from '../lib/renderer-readiness.mjs';
import { mapPool } from './map-pool.mjs';

const relayRoot = dirname(dirname(fileURLToPath(import.meta.url)));
const rendererDist = join(relayRoot, '..', 'desktop', 'out', 'renderer');
const webDir = join(relayRoot, 'renderer');
// Survives the staging wipe below: keyed by the hashed build filename and
// brotli quality, so dev (q5) and prod (q10/q11) caches never collide.
const cacheDir = join(relayRoot, '.web-precompress');

const compressBrotli = promisify(brotliCompress);

// woff2/png/ico arrive compressed; re-encoding them only burns build time.
// TrueType (KaTeX's fallback faces) is raw glyph tables and shrinks well.
const COMPRESSIBLE = new Set([
  '.ttf',
  '.js',
  '.mjs',
  '.css',
  '.html',
  '.json',
  '.webmanifest',
  '.svg',
  '.txt',
  '.map',
  '.wasm',
]);
const MIN_BYTES = 1024;
// Below this the encoded copy is not worth the extra file (and the extra stat
// on every request).
const KEEP_RATIO = 0.95;
// Quality 11 costs ~8s on the 7.6MB Monaco chunk for ~10% over quality 10.
const LARGE_FILE_BYTES = 2 * 1024 * 1024;
// Dev VPS deploys opt in via MIXDOG_DEV_VPS_FAST_BROTLI=1; production releases
// leave it unset and keep quality 10/11.
const DEV_VPS_FAST_BROTLI_QUALITY = 5;
// zlib's async API runs on the libuv threadpool, so this is real parallelism;
// the bound keeps peak memory to a handful of buffered chunks.
const CONCURRENCY = 6;

export function isFastDevBrotliEnabled(env = process.env) {
  return /^(1|true|yes)$/i.test(String(env?.MIXDOG_DEV_VPS_FAST_BROTLI || '').trim());
}

export function resolveBrotliQuality(byteLength, { fastBrotli = false } = {}) {
  if (fastBrotli) return DEV_VPS_FAST_BROTLI_QUALITY;
  return byteLength >= LARGE_FILE_BYTES ? 10 : 11;
}

export function brotliCacheName(relativeName, quality) {
  const cacheKey = relativeName.replaceAll('\\', '_').replaceAll('/', '_');
  return `${cacheKey}.q${quality}.br`;
}

export function stripDesktopFirstScreenHints(html) {
  return String(html).replace(
    /(<template id="mixdog-first-screen">)([\s\S]*?)(<\/template>)/,
    (_match, open, body, close) =>
      `${open}${body.replace(/[ \t]*<link\b[^>]*\bdata-mixdog-surface="desktop"[^>]*>\r?\n?/g, '')}${close}`
  );
}

function* walk(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) yield* walk(path);
    else if (entry.isFile()) yield path;
  }
}

export async function stageWeb({
  sourceDir = rendererDist,
  outputDir = webDir,
  cacheDir: precompressCacheDir = cacheDir,
  env = process.env,
} = {}) {
  const fastBrotli = isFastDevBrotliEnabled(env);
  const stats = { files: 0, raw: 0, brotli: 0, cacheHits: 0 };

  async function encode(cacheName, cacheable, produce) {
    const cachePath = join(precompressCacheDir, cacheName);
    if (cacheable && existsSync(cachePath)) {
      stats.cacheHits += 1;
      return readFileSync(cachePath);
    }
    const encoded = await produce();
    if (cacheable) {
      try {
        writeFileSync(cachePath, encoded);
      } catch {
        /* cache is optional */
      }
    }
    return encoded;
  }

  async function precompress(file) {
    const raw = readFileSync(file);
    if (raw.length < MIN_BYTES) return;
    const relativeName = relative(outputDir, file);
    const cacheable = HASHED_ASSET_NAME.test(relativeName);
    const quality = resolveBrotliQuality(raw.length, { fastBrotli });
    const brotliBody = await encode(brotliCacheName(relativeName, quality), cacheable, () =>
      compressBrotli(raw, {
        params: {
          [constants.BROTLI_PARAM_QUALITY]: quality,
          [constants.BROTLI_PARAM_SIZE_HINT]: raw.length,
        },
      })
    );
    if (brotliBody.length < raw.length * KEEP_RATIO) {
      writeFileSync(`${file}.br`, brotliBody);
      stats.files += 1;
      stats.raw += raw.length;
      stats.brotli += brotliBody.length;
    }
  }

  if (!existsSync(join(sourceDir, 'index.html'))) {
    throw new Error('renderer build not found. Run `npm run build` in apps/desktop first.');
  }
  rmSync(outputDir, { recursive: true, force: true });
  try {
    cpSync(sourceDir, outputDir, { recursive: true });
    const indexPath = join(outputDir, 'index.html');
    const sourceHtml = readFileSync(indexPath, 'utf8');
    const webHtml = stripDesktopFirstScreenHints(sourceHtml);
    if (webHtml !== sourceHtml) writeFileSync(indexPath, webHtml, 'utf8');
    inspectRenderer(outputDir);

    mkdirSync(precompressCacheDir, { recursive: true });

    const targets = [...walk(outputDir)].filter((file) => COMPRESSIBLE.has(extname(file).toLowerCase()));
    const startedAt = Date.now();
    await mapPool(targets, CONCURRENCY, precompress);

    const mb = (bytes) => `${(bytes / 1024 / 1024).toFixed(2)}MB`;
    const qualityNote = fastBrotli ? `, q${DEV_VPS_FAST_BROTLI_QUALITY}` : '';
    console.log(`[relay] staged web app -> ${outputDir}`);
    console.log(
      `[relay] precompressed ${stats.files} files: ${mb(stats.raw)} -> ${mb(stats.brotli)} brotli` +
        ` (${stats.cacheHits} cache hits${qualityNote}, ${((Date.now() - startedAt) / 1000).toFixed(1)}s)`
    );
  } catch (error) {
    rmSync(outputDir, { recursive: true, force: true });
    throw error;
  }
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  try {
    await stageWeb();
  } catch (error) {
    console.error(`[relay] ${error?.message || error}`);
    process.exit(1);
  }
}
