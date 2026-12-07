#!/usr/bin/env node
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { createRequire } from 'node:module';
import { posix, resolve, sep } from 'node:path';
import { pathToFileURL } from 'node:url';

const requireFromHere = createRequire(import.meta.url);

/** Built outputs that the main entry and its lazy chunks resolve at runtime. */
const REQUIRED_BUILT_OUTPUT_PATHS = Object.freeze([
  'out/main/index.js',
  'out/preload/index.js',
  'out/preload/computer-overlay.js',
  'out/preload/remote-window.js',
  'out/preload/browser-login.js',
  'out/preload/browser-page.js',
  'out/preload/desktop-pet.js',
  'out/preload/host-confirm.js',
  'out/preload/remote-webrtc-sender.js',
  'out/renderer/index.html',
  'out/renderer/desktop-pet.html',
  'out/renderer/remote-webrtc-sender.html',
  'out/main/assets/echarts.min.js',
  'out/main/assets/mermaid.min.js',
]);

// Bundled copies intentionally omit the Windows ACL worker and check existsSync before using it.
const OPTIONAL_RELATIVE_URL_TARGETS = new Set(['./file-permissions-worker.mjs']);

function normalizeRel(path) {
  return posix.normalize(String(path).replaceAll('\\', '/')).replace(/^\/+/, '');
}

function listFilesOnDisk(rootDir, prefix = 'out') {
  const files = new Set();
  const walk = (dir, relBase) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const full = resolve(dir, entry.name);
      const rel = `${relBase}/${entry.name}`;
      if (entry.isDirectory() || (entry.isSymbolicLink() && statSync(full).isDirectory())) walk(full, rel);
      else if (entry.isFile() || (entry.isSymbolicLink() && statSync(full).isFile())) files.add(normalizeRel(rel));
    }
  };
  if (existsSync(rootDir) && statSync(rootDir).isDirectory()) walk(rootDir, prefix);
  return files;
}

/** Extracts every relative built-output path referenced by an emitted main JS file. */
function extractReferencedBuiltPaths(fileRel, source) {
  const relDir = posix.dirname(normalizeRel(fileRel));
  const refs = [];
  const add = (kind, raw, target) =>
    refs.push({ file: normalizeRel(fileRel), kind, raw, target: normalizeRel(target) });

  // Preload helper calls: builtPreloadPath('...') / resolveBuiltPreloadPath('...')
  for (const match of source.matchAll(
    /\b(?:builtPreloadPath|resolveBuiltPreloadPath)(?:\$\d+)?\s*\(\s*(['"])([^'"\\]+)\1/g
  )) {
    const file = match[2];
    add('preload-helper', match[0], posix.join('out/preload', file));
  }

  // Main asset helper calls: resolveBuiltMainAssetPath('...') / resolveVisualizeVendorAssetPath('...') / readVisualizeVendorAsset('...')
  for (const match of source.matchAll(
    /\b(?:resolveBuiltMainAssetPath|resolveVisualizeVendorAssetPath|readVisualizeVendorAsset)(?:\$\d+)?\s*\(\s*(['"])([^'"\\]+)\1/g
  )) {
    const file = match[2];
    add('main-asset-helper', match[0], posix.join('out/main/assets', file));
  }

  // Direct join(__dirname | import.meta.dirname, '<rel>'[, '<more>']) calls.
  // Evaluated relative to the emitted file's own directory so chunk-relative bugs in out/main/chunks/ fail.
  for (const match of source.matchAll(
    /(?:[\w$]+\.)?join(?:\$\d+)?\s*\(\s*(?:__dirname|import\.meta\.dirname)\s*,\s*(['"])([^'"\\]+)\1(?:\s*,\s*(['"])([^'"\\]+)\3)?/g
  )) {
    const first = match[2];
    const second = match[4];
    const joined = second ? posix.join(relDir, first, second) : posix.join(relDir, first);
    const target = joined === 'out/renderer' ? 'out/renderer/index.html' : joined;
    add('dirname-join', match[0], target);
  }

  // Relative new URL('./...' | '../...', import.meta.url) calls.
  for (const match of source.matchAll(/\bnew\s+URL\s*\(\s*(['"])(\.\.?\/[^'"\\]+)\1\s*,\s*import\.meta\.url\s*\)/g)) {
    const specifier = match[2];
    if (OPTIONAL_RELATIVE_URL_TARGETS.has(specifier)) continue;
    add('relative-url', match[0], posix.join(relDir, specifier));
  }

  return refs;
}

function verifyBuiltOutputTree({ files, readText, label }) {
  const errors = [];
  const verified = new Set();

  for (const required of REQUIRED_BUILT_OUTPUT_PATHS) {
    if (!files.has(required)) errors.push(`missing required built file: ${required}`);
    else verified.add(required);
  }

  const mainJsFiles = [...files]
    .filter(
      (rel) =>
        rel.startsWith('out/main/') &&
        !rel.startsWith('out/main/assets/') &&
        rel.endsWith('.js') &&
        rel !== 'out/main/capture-window.js'
    )
    .sort();
  if (!mainJsFiles.includes('out/main/index.js')) {
    errors.push('missing out/main/index.js');
  }

  const checkedRefs = [];
  for (const fileRel of mainJsFiles) {
    const source = readText(fileRel);
    const refs = extractReferencedBuiltPaths(fileRel, source);
    for (const ref of refs) {
      checkedRefs.push(ref);
      if (!files.has(ref.target)) {
        errors.push(`${ref.file} (${ref.kind}): "${ref.raw}" resolves to missing path "${ref.target}"`);
      } else {
        verified.add(ref.target);
      }
    }
  }

  if (errors.length > 0) {
    throw new Error(`Built output path verification failed for ${label}:\n- ${errors.join('\n- ')}`);
  }

  const chunkFiles = mainJsFiles.filter((rel) => rel.startsWith('out/main/chunks/'));
  return {
    mainFilesChecked: mainJsFiles.length,
    chunksChecked: chunkFiles.length,
    referencesChecked: checkedRefs.length,
    verifiedPaths: [...verified].sort(),
  };
}

/** Verifies every required and chunk-referenced built output path inside an electron-vite `out` directory. */
function assertBuiltOutputPaths(outDir) {
  const resolvedOutDir = resolve(outDir);
  const files = listFilesOnDisk(resolvedOutDir, 'out');
  return verifyBuiltOutputTree({
    files,
    readText: (rel) => readFileSync(resolve(resolvedOutDir, rel.replace(/^out\//, '')), 'utf8'),
    label: resolvedOutDir,
  });
}

/** Verifies every required and chunk-referenced built output path inside a staged `app.asar` archive. */
export function assertBuiltOutputPathsInAsar(archivePath) {
  const { extractFile, listPackage } = requireFromHere('@electron/asar');
  const resolvedArchive = resolve(archivePath);
  const files = new Set(listPackage(resolvedArchive).map((entry) => normalizeRel(entry)));
  return verifyBuiltOutputTree({
    files,
    readText: (rel) => extractFile(resolvedArchive, rel.replaceAll('/', sep)).toString('utf8'),
    label: resolvedArchive,
  });
}

const invokedPath = process.argv[1] ? pathToFileURL(resolve(process.argv[1])).href : '';
if (invokedPath === import.meta.url) {
  const arg = (name) => process.argv.find((value) => value.startsWith(`--${name}=`))?.slice(name.length + 3);
  try {
    const outArg = arg('out');
    const asarArg = arg('asar');
    const report = asarArg ? assertBuiltOutputPathsInAsar(asarArg) : outArg ? assertBuiltOutputPaths(outArg) : null;
    if (!report) {
      throw new Error('usage: verify-built-paths.mjs --out=<outDir> | --asar=<app.asar>');
    }
    console.log(
      `[verify-built-paths] ok: ${report.mainFilesChecked} main file(s) (${report.chunksChecked} chunk(s)), ` +
        `${report.referencesChecked} reference(s), ${report.verifiedPaths.length} unique target(s) verified:`
    );
    for (const path of report.verifiedPaths) console.log(`  ok ${path}`);
  } catch (error) {
    console.error(`[verify-built-paths] failed: ${error.message}`);
    process.exitCode = 1;
  }
}
